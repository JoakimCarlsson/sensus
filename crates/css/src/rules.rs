//! The shorthands of the lines in gaps: `rule`, `column-rule-inset` and the
//! like.

use crate::grammar::{Kind, Node, Range};
use crate::parse::{Reader, join_layers};
use crate::property::Property;
use crate::token::Token;
use crate::value::Value;
use crate::word::Word;

/// What one rule is made of.
const PARTS: [Property; 3] = [
    Property::BORDER_TOP_WIDTH,
    Property::BORDER_TOP_STYLE,
    Property::BORDER_TOP_COLOR,
];

/// Reads one rule: a width, a style and a colour in any order, at least one.
fn rule(reader: &mut Reader) -> Option<[Value; 3]> {
    let mut found: [Option<Value>; 3] = [None, None, None];
    loop {
        let mut has_progress = false;
        for (property, place) in PARTS.iter().zip(&mut found) {
            if place.is_none()
                && let Some(value) = reader.longhand(*property)
            {
                *place = Some(value);
                has_progress = true;
            }
        }
        if !has_progress {
            break;
        }
    }
    if found.iter().all(Option::is_none) {
        return None;
    }
    let [width, style, color] = found;
    Some([
        width.unwrap_or_else(|| Word::MEDIUM.into()),
        style.unwrap_or_else(|| Word::NONE.into()),
        color.unwrap_or_else(|| Word::CURRENTCOLOR.into()),
    ])
}

/// Takes a comma.
fn comma(reader: &mut Reader) -> bool {
    reader.input.skip_space();
    reader.input.eat(&Token::Comma)
}

/// Reads `repeat(count, rule#)` and returns the count with the rules.
fn repeat(reader: &mut Reader) -> Option<(Value, Vec<[Value; 3]>)> {
    reader.input.next();
    reader.input.skip_space();
    let count = if reader.input.eat_word(Word::AUTO) {
        Value::from(Word::AUTO)
    } else {
        let mut found = Vec::new();
        let range = Range(1.0, f64::INFINITY);
        if !reader.node(&Node::Value(Kind::Integer, range), &mut found) {
            return None;
        }
        found.pop()?
    };
    let mut rules = Vec::new();
    while comma(reader) {
        rules.push(rule(reader)?);
    }
    reader.input.skip_space();
    let is_closed = reader.input.is_done() || reader.input.eat(&Token::ParenClose);
    (is_closed && !rules.is_empty()).then_some((count, rules))
}

/// Reads a list of rules and returns the lists of widths, styles and colours.
/// Only one repeater may be `auto`.
fn list(reader: &mut Reader) -> Option<[Value; 3]> {
    let mut layers: [Vec<Vec<Value>>; 3] = Default::default();
    let mut has_auto = false;
    loop {
        reader.input.skip_space();
        let is_repeat = reader.input.peek_word() == Some(Word::REPEAT)
            && matches!(reader.input.peek(), Some(Token::Function(_)));
        if is_repeat {
            let (count, rules) = repeat(reader)?;
            if count.is(Word::AUTO) && std::mem::replace(&mut has_auto, true) {
                return None;
            }
            for (part, layer) in layers.iter_mut().enumerate() {
                let mut items = vec![count.clone()];
                for rule in &rules {
                    items.extend([Value::Mark(','), rule[part].clone()]);
                }
                layer.push(vec![Value::function(Word::REPEAT, items)]);
            }
        } else {
            for (layer, value) in layers.iter_mut().zip(rule(reader)?) {
                layer.push(vec![value]);
            }
        }
        if !comma(reader) {
            break;
        }
    }
    Some(layers.map(|layer| Value::list(join_layers(layer))))
}

/// Reads `column-rule`, `row-rule` or `rule`, which set both directions.
///
/// Returns nothing if it is not valid.
pub fn expand_rule(
    reader: &mut Reader,
    longhands: &[Property],
    out: &mut Vec<(Property, Value)>,
) -> Option<()> {
    let values = list(reader)?;
    out.extend(
        longhands
            .iter()
            .copied()
            .zip(values.iter().cycle().cloned()),
    );
    Some(())
}

/// Reads a shorthand that gives several properties the same value.
///
/// Returns nothing if it is not valid.
pub fn expand_both(
    reader: &mut Reader,
    longhands: &[Property],
    out: &mut Vec<(Property, Value)>,
) -> Option<()> {
    let value = reader.longhand(*longhands.first()?)?;
    out.extend(longhands.iter().map(|each| (*each, value.clone())));
    Some(())
}

/// Reads one or two values: a start and an end.
fn pair(reader: &mut Reader, property: Property) -> Option<[Value; 2]> {
    let start = reader.longhand(property)?;
    let end = reader.longhand(property).unwrap_or_else(|| start.clone());
    Some([start, end])
}

/// Reads `column-rule-inset`, `row-rule-inset` or `rule-inset`: the insets at
/// caps, and after a slash those at junctions.
///
/// Returns nothing if it is not valid.
pub fn expand_inset(
    reader: &mut Reader,
    longhands: &[Property],
    out: &mut Vec<(Property, Value)>,
) -> Option<()> {
    let property = *longhands.first()?;
    let cap = pair(reader, property)?;
    reader.input.skip_space();
    let junction = if reader.input.eat(&Token::Delim('/')) {
        pair(reader, property)?
    } else {
        cap.clone()
    };
    let values = cap.into_iter().chain(junction).cycle();
    out.extend(longhands.iter().copied().zip(values));
    Some(())
}

/// Writes a list of rules from the lists of widths, styles and colours, or
/// nothing if they do not go together.
fn write_list(values: &[Value]) -> Option<String> {
    let [widths, styles, colors] = [0, 1, 2].map(|at| values[at].layers().collect::<Vec<_>>());
    if widths.len() != styles.len() || widths.len() != colors.len() {
        return None;
    }
    let one = |width: &Value, style: &Value, color: &Value| {
        let is_width = *width != Value::from(Word::MEDIUM);
        let kept = [
            is_width.then_some(width),
            (!style.is(Word::NONE)).then_some(style),
            (!color.is(Word::CURRENTCOLOR)).then_some(color),
        ];
        let parts: Vec<String> = kept.into_iter().flatten().map(Value::to_string).collect();
        if parts.is_empty() {
            width.to_string()
        } else {
            parts.join(" ")
        }
    };
    let mut rules = Vec::with_capacity(widths.len());
    for ((width, style), color) in widths.iter().zip(&styles).zip(&colors) {
        let [width, style, color] = [width.first()?, style.first()?, color.first()?];
        let functions = (
            width.as_function(),
            style.as_function(),
            color.as_function().filter(|own| own.name == Word::REPEAT),
        );
        rules.push(match functions {
            (Some(width), Some(style), Some(color)) => {
                let own = |items: &[Value]| {
                    let items = items.iter().filter(|item| **item != Value::Mark(','));
                    items.cloned().collect::<Vec<_>>()
                };
                let [widths, styles, colors] = [width, style, color].map(|f| own(&f.items));
                if widths.len() != styles.len()
                    || widths.len() != colors.len()
                    || widths.first() != styles.first()
                    || widths.first() != colors.first()
                {
                    return None;
                }
                let inner: Vec<String> = (1..widths.len())
                    .map(|at| one(&widths[at], &styles[at], &colors[at]))
                    .collect();
                format!("repeat({}, {})", widths.first()?, inner.join(", "))
            }
            (None, None, None) => one(width, style, color),
            _ => return None,
        });
    }
    Some(rules.join(", "))
}

/// Writes `column-rule`, `row-rule` or `rule` from the values it sets, or
/// nothing if they cannot be written that way.
pub fn contract_rule(values: &[Value]) -> Option<String> {
    let (first, rest) = values.split_at(3);
    (rest.is_empty() || first == rest).then(|| write_list(first))?
}

/// Writes a shorthand whose properties all have one value.
pub fn contract_both(values: &[Value]) -> Option<String> {
    let first = values.first()?;
    let is_same = values.iter().all(|value| value == first);
    is_same.then(|| first.to_string())
}

/// Writes `column-rule-inset`, `row-rule-inset` or `rule-inset`.
pub fn contract_inset(values: &[Value]) -> Option<String> {
    let (first, rest) = values.split_at(4);
    if !rest.is_empty() && first != rest {
        return None;
    }
    let pair = |start: &Value, end: &Value| {
        if start == end {
            start.to_string()
        } else {
            format!("{start} {end}")
        }
    };
    let cap = pair(&first[0], &first[1]);
    let junction = pair(&first[2], &first[3]);
    Some(if cap == junction {
        cap
    } else {
        format!("{cap} / {junction}")
    })
}
