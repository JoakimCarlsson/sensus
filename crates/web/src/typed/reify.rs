//! Turns values of properties into objects of the Typed OM.

use super::components::{component, matrix_component, transform_object};
use super::numeric::{self, Tree, canonical};
use super::{
    keyword_object, numeric_object, opaque_object, type_error, unit_object, unparsed_object,
    variable_object,
};
use crate::web::Web;
use css::block::{Block, Target};
use css::parse::{Context, Piece, needs_element, split};
use css::transform::Matrix;
use css::value::{Unit, Value as Css};
use css::{Property, Token};
use gc::List;
use js::object::Obj;
use js::value::{Result, Value};

/// The keywords all properties take.
const GLOBAL: [&str; 6] = [
    "initial",
    "inherit",
    "unset",
    "revert",
    "revert-layer",
    "revert-rule",
];

/// The properties whose values are lists between commas.
const LISTS: [&str; 27] = [
    "animation-composition",
    "animation-delay",
    "animation-direction",
    "animation-duration",
    "animation-fill-mode",
    "animation-iteration-count",
    "animation-name",
    "animation-play-state",
    "animation-timing-function",
    "background-attachment",
    "background-blend-mode",
    "background-clip",
    "background-image",
    "background-origin",
    "background-position",
    "background-repeat",
    "background-size",
    "box-shadow",
    "mask-image",
    "mask-mode",
    "text-shadow",
    "transition-delay",
    "transition-duration",
    "transition-property",
    "transition-timing-function",
    "transition-behavior",
    "will-change",
];

/// The properties that can hold an image.
const IMAGES: [&str; 6] = [
    "background-image",
    "border-image-source",
    "list-style-image",
    "mask-image",
    "shape-outside",
    "content",
];

/// Reports whether a property takes several values between commas.
pub(super) fn is_list(target: Target) -> bool {
    matches!(target, Target::Known(_)) && LISTS.contains(&target.name())
}

/// Reports whether a text is a keyword all properties take.
pub(super) fn is_global(text: &str) -> bool {
    GLOBAL.iter().any(|word| word.eq_ignore_ascii_case(text))
}

/// Reports whether a text is a value the property takes.
pub(super) fn is_valid(target: Target, text: &str) -> bool {
    let text = css::preprocess(text);
    Block::default().set(target, &text, false, Context::default())
}

/// Reports whether a text depends on the element it is used for.
pub(super) fn has_reference(text: &str) -> bool {
    needs_element(&split(text)) == Some(true)
}

/// The shorthands that set the two sides of an axis and are supported like
/// longhands.
const PAIRS: [&str; 10] = [
    "margin-block",
    "margin-inline",
    "padding-block",
    "padding-inline",
    "inset-block",
    "inset-inline",
    "border-block-width",
    "border-inline-width",
    "border-block-color",
    "border-inline-color",
];

/// Reports whether a property is a shorthand whose values are not supported.
pub(super) fn is_opaque_shorthand(target: Target) -> bool {
    matches!(target, Target::Known(property) if property.is_shorthand())
        && !PAIRS.contains(&target.name())
}

/// The properties whose values, other than the keywords they name, are not
/// supported.
const UNSUPPORTED: [&str; 5] = [
    "vertical-align",
    "grid-row-start",
    "grid-row-end",
    "grid-column-start",
    "grid-column-end",
];

/// The properties whose computed values are lists that are not supported.
const COMPUTED_UNSUPPORTED: [&str; 11] = [
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-image-outset",
    "border-image-repeat",
    "border-image-slice",
    "border-image-width",
    "column-rule-style",
    "column-rule-width",
    "scroll-snap-align",
];

/// Reports whether the computed value of a property is not supported.
pub(super) fn has_unsupported_computed(target: Target, text: &str) -> bool {
    COMPUTED_UNSUPPORTED.contains(&target.name())
        || (target.name() == "offset-rotate" && text.eq_ignore_ascii_case("reverse"))
}

/// Reports whether the numbers of a property are not supported.
fn is_unsupported(target: Target) -> bool {
    UNSUPPORTED.contains(&target.name())
}

/// Reports whether a property keeps a single keyword as such.
fn keeps_keyword(target: Target, word: &str) -> bool {
    if is_global(word) {
        return true;
    }
    if is_opaque_shorthand(target) {
        return false;
    }
    let is = |known: &str| word.eq_ignore_ascii_case(known);
    match target.name() {
        "font-family" | "vertical-align" => false,
        "will-change" => is("auto"),
        "transition-property" | "counter-increment" | "counter-reset" | "counter-set" => is("none"),
        "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => is("auto"),
        "fill" | "stroke" => is("none"),
        name if name.ends_with("color") => is("currentcolor") || is("auto"),
        _ => true,
    }
}

/// Returns the pieces of a text between the brackets of the function that
/// starts at `from`, and where the function ends.
fn group_end(pieces: &[Piece], from: usize) -> usize {
    let mut depth = 0;
    for (at, piece) in pieces.iter().enumerate().skip(from) {
        match piece.token {
            Token::Function(_) | Token::ParenOpen => depth += 1,
            Token::ParenClose => {
                depth -= 1;
                if depth == 0 {
                    return at;
                }
            }
            _ => {}
        }
    }
    pieces.len()
}

/// Makes a `CSSUnparsedValue` of a text, with its references to variables.
pub(super) fn unparsed(web: &Web, text: &str, depth: usize) -> Obj {
    let pieces = split(text);
    let offset = |at: usize| pieces.get(at).map_or(text.len(), |piece| piece.start);
    let mut parts: List<'_, Value> = List::new(&web.heap);
    let mut done = 0;
    let mut at = 0;
    while at < pieces.len() {
        let is_var =
            matches!(&pieces[at].token, Token::Function(name) if name.eq_ignore_ascii_case("var"));
        if !is_var || depth > 32 {
            at += 1;
            continue;
        }
        let end = group_end(&pieces, at);
        let mut inside = (at + 1..end).filter(|at| pieces[*at].token != Token::Whitespace);
        let name = inside.next().and_then(|at| match &pieces[at].token {
            Token::Ident(name) => Some(name.to_string()),
            _ => None,
        });
        let Some(name) = name else {
            at += 1;
            continue;
        };
        if offset(at) > done {
            let before = web.text(&text[done..offset(at)]);
            parts.push(before);
        }
        let fallback = match inside.next() {
            Some(comma) if pieces[comma].token == Token::Comma => {
                let rest = &text[offset(comma + 1)..offset(end)];
                unparsed(web, rest, depth + 1).into()
            }
            _ => Value::NULL,
        };
        parts.push(fallback);
        let reference = variable_object(web, None, name, fallback);
        parts.pop();
        parts.push(reference.into());
        done = offset(end + 1);
        at = end + 1;
    }
    if done < text.len() {
        let rest = web.text(&text[done..]);
        parts.push(rest);
    }
    unparsed_object(web, None, &parts)
}

/// Returns the arguments of the functions a text is made of, with their names.
fn functions(text: &str) -> Option<Vec<(String, Vec<String>)>> {
    let pieces = split(text);
    let offset = |at: usize| pieces.get(at).map_or(text.len(), |piece| piece.start);
    let mut all = Vec::new();
    let mut at = 0;
    while at < pieces.len() {
        match &pieces[at].token {
            Token::Whitespace => at += 1,
            Token::Function(name) => {
                let end = group_end(&pieces, at);
                let mut arguments = Vec::new();
                let mut start = at + 1;
                let mut inner = at + 1;
                while inner < end {
                    match pieces[inner].token {
                        Token::Function(_) | Token::ParenOpen => {
                            inner = group_end(&pieces, inner);
                        }
                        Token::Comma => {
                            arguments.push(text[offset(start)..offset(inner)].trim().to_owned());
                            start = inner + 1;
                        }
                        _ => {}
                    }
                    inner += 1;
                }
                arguments.push(text[offset(start)..offset(end)].trim().to_owned());
                all.push((name.to_ascii_lowercase(), arguments));
                at = end + 1;
            }
            _ => return None,
        }
    }
    (!all.is_empty()).then_some(all)
}

/// Makes the component one function of `transform` stands for.
fn read_component(web: &Web, name: &str, arguments: &[String]) -> Option<Obj> {
    if name == "matrix" || name == "matrix3d" {
        let numbers: Option<Vec<f64>> = arguments.iter().map(|text| text.parse().ok()).collect();
        let numbers = numbers?;
        return match numbers.len() {
            6 => {
                let six = std::array::from_fn(|at| numbers[at]);
                Some(matrix_component(web, None, Matrix::flat(six), true))
            }
            16 => {
                let all = std::array::from_fn(|at| numbers[at]);
                Some(matrix_component(web, None, Matrix(all), false))
            }
            _ => None,
        };
    }
    let read: Option<Vec<Option<Tree>>> = arguments
        .iter()
        .map(|text| {
            if text.eq_ignore_ascii_case("none") {
                Some(None)
            } else {
                numeric::parse(text).map(Some)
            }
        })
        .collect();
    let read = read?;
    let length = |at: usize| match read.get(at) {
        Some(Some(Tree::Unit(value, "number"))) if *value == 0.0 => Some(Tree::Unit(0.0, "px")),
        Some(Some(tree)) => Some(tree.clone()),
        _ => None,
    };
    let angle = |at: usize| match read.get(at) {
        Some(Some(Tree::Unit(value, "number"))) if *value == 0.0 => Some(Tree::Unit(0.0, "deg")),
        Some(Some(tree)) => Some(tree.clone()),
        _ => None,
    };
    let number = |at: usize| match read.get(at) {
        Some(Some(Tree::Unit(value, "percent"))) => Some(Tree::Unit(value / 100.0, "number")),
        Some(Some(tree)) => Some(tree.clone()),
        _ => None,
    };
    let fixed = |value: f64, unit: &'static str| Some(Tree::Unit(value, unit));
    let (interface, is_flat, parts): (&str, bool, Vec<Option<Tree>>) = match name {
        "translate" => (
            "CSSTranslate",
            true,
            vec![length(0), length(1).or(fixed(0.0, "px")), fixed(0.0, "px")],
        ),
        "translatex" => (
            "CSSTranslate",
            true,
            vec![length(0), fixed(0.0, "px"), fixed(0.0, "px")],
        ),
        "translatey" => (
            "CSSTranslate",
            true,
            vec![fixed(0.0, "px"), length(0), fixed(0.0, "px")],
        ),
        "translatez" => (
            "CSSTranslate",
            false,
            vec![fixed(0.0, "px"), fixed(0.0, "px"), length(0)],
        ),
        "translate3d" => ("CSSTranslate", false, vec![length(0), length(1), length(2)]),
        "scale" => (
            "CSSScale",
            true,
            vec![
                number(0),
                number(1).or_else(|| number(0)),
                fixed(1.0, "number"),
            ],
        ),
        "scalex" => (
            "CSSScale",
            true,
            vec![number(0), fixed(1.0, "number"), fixed(1.0, "number")],
        ),
        "scaley" => (
            "CSSScale",
            true,
            vec![fixed(1.0, "number"), number(0), fixed(1.0, "number")],
        ),
        "scalez" => (
            "CSSScale",
            false,
            vec![fixed(1.0, "number"), fixed(1.0, "number"), number(0)],
        ),
        "scale3d" => ("CSSScale", false, vec![number(0), number(1), number(2)]),
        "rotate" | "rotatex" | "rotatey" | "rotatez" => {
            let [x, y, z] = match name {
                "rotatex" => [1.0, 0.0, 0.0],
                "rotatey" => [0.0, 1.0, 0.0],
                _ => [0.0, 0.0, 1.0],
            };
            (
                "CSSRotate",
                name == "rotate",
                vec![
                    fixed(x, "number"),
                    fixed(y, "number"),
                    fixed(z, "number"),
                    angle(0),
                ],
            )
        }
        "rotate3d" => (
            "CSSRotate",
            false,
            vec![number(0), number(1), number(2), angle(3)],
        ),
        "skew" => (
            "CSSSkew",
            true,
            vec![angle(0), angle(1).or(fixed(0.0, "deg"))],
        ),
        "skewx" => ("CSSSkewX", true, vec![angle(0)]),
        "skewy" => ("CSSSkewY", true, vec![angle(0)]),
        "perspective" => ("CSSPerspective", false, vec![length(0)]),
        _ => return None,
    };
    let mut values: List<'_, Value> = List::new(&web.heap);
    for part in parts {
        let object = match part {
            Some(tree) => numeric_object(web, &tree),
            None if interface == "CSSPerspective" => keyword_object(web, None, "none"),
            None => return None,
        };
        values.push(object.into());
    }
    Some(component(web, None, interface, is_flat, &values))
}

/// Makes a `CSSTransformValue` of the text of `transform`.
fn read_transform(web: &Web, text: &str) -> Option<Obj> {
    let found = functions(text)?;
    let mut parts: List<'_, Obj> = List::new(&web.heap);
    for (name, arguments) in &found {
        let part = read_component(web, name, arguments)?;
        parts.push(part);
    }
    Some(transform_object(web, None, &parts))
}

/// The properties whose plain numbers are lengths when they are computed.
const STROKE_LENGTHS: [&str; 3] = ["stroke-width", "stroke-dashoffset", "stroke-dasharray"];

/// Returns the keyword of a width a percentage stands for.
fn font_stretch_word(percent: f64) -> Option<&'static str> {
    let words = [
        (50.0, "ultra-condensed"),
        (62.5, "extra-condensed"),
        (75.0, "condensed"),
        (87.5, "semi-condensed"),
        (100.0, "normal"),
        (112.5, "semi-expanded"),
        (125.0, "expanded"),
        (150.0, "extra-expanded"),
        (200.0, "ultra-expanded"),
    ];
    words
        .iter()
        .find(|(own, _)| *own == percent)
        .map(|(_, word)| *word)
}

/// Makes the object for one value of a property that is written as a text.
pub(super) fn reify_text(web: &Web, target: Target, text: &str) -> Obj {
    let text = text.trim();
    if matches!(target, Target::Custom(_)) {
        if is_global(text) {
            return keyword_object(web, None, text);
        }
        return unparsed(web, text, 0);
    }
    if has_reference(text) {
        return unparsed(web, text, 0);
    }
    let pieces = split(text);
    if let [piece] = &pieces[..]
        && let Token::Ident(word) = &piece.token
    {
        return if keeps_keyword(target, word) {
            keyword_object(web, None, word)
        } else {
            opaque_object(web, Some(target), text, false)
        };
    }
    let step = match text {
        "steps(1, start)" => Some("step-start"),
        "steps(1)" => Some("step-end"),
        _ => None,
    };
    if let Some(step) = step {
        return keyword_object(web, None, step);
    }
    if !is_opaque_shorthand(target) && !is_unsupported(target) {
        if target.name() == "transform"
            && let Some(found) = read_transform(web, text)
        {
            return found;
        }
        if let Some(tree) = numeric::parse(text) {
            return numeric_object(web, &tree);
        }
        let is_image = text.starts_with("url(") || text.contains("gradient(");
        if is_image && IMAGES.contains(&target.name()) {
            return opaque_object(web, None, text, true);
        }
    }
    opaque_object(web, Some(target), text, false)
}

/// Makes the object for one value of a property. Computed numbers are given in
/// canonical units.
pub(super) fn reify_value(web: &Web, target: Target, value: &Css, is_computed: bool) -> Obj {
    let number = |number: f64, unit: &'static str| {
        if is_computed {
            let (unit, factor) = canonical(unit);
            unit_object(web, None, number * factor, unit)
        } else {
            unit_object(web, None, number, unit)
        }
    };
    let is_custom = matches!(target, Target::Custom(_));
    let is_plain = !is_custom && !is_unsupported(target);
    if is_plain
        && matches!(target.name(), "background-size" | "mask-size")
        && let [one, other] = value.items()
        && other.is(css::Word::AUTO)
    {
        return reify_value(web, target, one, is_computed);
    }
    match value {
        Css::Percent(percent)
            if is_plain && matches!(target.name(), "font-stretch" | "font-width") =>
        {
            match font_stretch_word(*percent) {
                Some(word) => keyword_object(web, None, word),
                None => number(*percent, "percent"),
            }
        }
        Css::Size(0.0, _) | Css::Number(0.0)
            if is_computed && target.name() == "letter-spacing" =>
        {
            keyword_object(web, None, "normal")
        }
        Css::Number(value) if is_computed && STROKE_LENGTHS.contains(&target.name()) => {
            number(*value, "px")
        }
        Css::Number(value) if is_plain => number(*value, "number"),
        Css::Percent(value) if is_plain => number(*value, "percent"),
        Css::Size(value, unit) if is_plain => number(*value, Unit::name(*unit)),
        Css::Word(word) if is_plain && word.name().eq_ignore_ascii_case("currentcolor") => {
            keyword_object(web, None, word.name())
        }
        Css::Word(word) if is_global(word.name()) => keyword_object(web, None, word.name()),
        Css::Raw(raw) | Css::Part(_, raw) => {
            if is_custom || has_reference(&raw.text) {
                unparsed(web, &raw.text, 0)
            } else {
                opaque_object(web, Some(target), &raw.text, false)
            }
        }
        other => {
            let text = other.to_string();
            let made = reify_text(web, target, &text);
            if is_computed
                && matches!(other, Css::Calc(_))
                && let Some(Tree::Math(_, list)) = super::tree_of(made)
                && let [Tree::Unit(value, unit)] = &list[..]
            {
                return unit_object(web, None, *value, unit);
            }
            made
        }
    }
}

/// Returns the values between the commas of a value of a property, or the value
/// itself for one that is no list.
pub(super) fn layers(target: Target, value: &Css) -> Vec<Css> {
    if !is_list(target) {
        return vec![value.clone()];
    }
    value
        .layers()
        .map(|layer| Css::list(layer.to_vec()))
        .collect()
}

/// Does `CSSStyleValue.parse`, or `parseAll` if `is_all` is set.
///
/// # Errors
///
/// Fails when there is no such property or it does not take the text.
pub(super) fn parse(web: &Web, args: &[Value], is_all: bool) -> Result {
    let name = web.string(args[0]);
    let text = css::preprocess(&web.string(args[1])).into_owned();
    let Some(target) = Target::find(&name) else {
        return Err(type_error(web, "Invalid property name"));
    };
    if matches!(target, Target::Custom(_)) && text.trim().is_empty() {
        return Err(type_error(web, "The value cannot be parsed"));
    }
    let mut block = Block::default();
    if !block.set(target, &text, false, Context::default()) {
        return Err(type_error(web, "The value cannot be parsed"));
    }
    let is_whole = matches!(target, Target::Custom(_))
        || matches!(target, Target::Known(property) if property.is_shorthand())
        || has_reference(&text);
    let mut all: List<'_, Value> = List::new(&web.heap);
    if is_whole {
        let made = reify_text(web, target, &text);
        all.push(made.into());
    } else if let Some(value) = block.value(target) {
        for layer in layers(target, value) {
            let made = reify_value(web, target, &layer, false);
            all.push(made.into());
        }
    }
    if is_all {
        return Ok(web.new_array(&all).into());
    }
    Ok(all.first().copied().unwrap_or(Value::UNDEFINED))
}

/// Returns a property as a target for shorthands and longhands alike.
pub(super) fn known(property: Property) -> Target {
    Target::Known(property)
}
