//! Properties that set others.

use crate::generated::LONGHANDS;
use crate::grammar::{Kind, Node, Range};
use crate::parse::{Reader, join_layers, parse_longhand, shorten_sides};
use crate::property::Property;
use crate::rules;
use crate::token::Token;
use crate::value::{Unit, Value};
use crate::word::Word;

/// What a shorthand sets.
type Pairs = Vec<(Property, Value)>;

/// Returns the properties `all` sets.
pub fn everything() -> impl Iterator<Item = Property> {
    let all = (0..LONGHANDS as u16).map(Property);
    all.filter(|property| !matches!(*property, Property::DIRECTION | Property::UNICODE_BIDI))
}

/// How a shorthand sets others.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// One to four values for the sides of a box.
    Sides,
    /// One or two values.
    Pair,
    /// Each in any order.
    Any,
    /// Its own way.
    Own,
}

/// Returns how a shorthand sets others.
fn way(property: Property) -> Way {
    match property {
        Property::MARGIN
        | Property::PADDING
        | Property::INSET
        | Property::BORDER_WIDTH
        | Property::BORDER_STYLE
        | Property::BORDER_COLOR
        | Property::SCROLL_MARGIN
        | Property::SCROLL_PADDING
        | Property::CORNER_SHAPE => Way::Sides,
        Property::MARGIN_BLOCK
        | Property::MARGIN_INLINE
        | Property::PADDING_BLOCK
        | Property::PADDING_INLINE
        | Property::INSET_BLOCK
        | Property::INSET_INLINE
        | Property::SCROLL_MARGIN_BLOCK
        | Property::SCROLL_MARGIN_INLINE
        | Property::SCROLL_PADDING_BLOCK
        | Property::SCROLL_PADDING_INLINE
        | Property::BORDER_BLOCK_WIDTH
        | Property::BORDER_BLOCK_STYLE
        | Property::BORDER_BLOCK_COLOR
        | Property::BORDER_INLINE_WIDTH
        | Property::BORDER_INLINE_STYLE
        | Property::BORDER_INLINE_COLOR
        | Property::CORNER_TOP_SHAPE
        | Property::CORNER_BOTTOM_SHAPE
        | Property::CORNER_LEFT_SHAPE
        | Property::CORNER_RIGHT_SHAPE
        | Property::CORNER_BLOCK_START_SHAPE
        | Property::CORNER_BLOCK_END_SHAPE
        | Property::CORNER_INLINE_START_SHAPE
        | Property::CORNER_INLINE_END_SHAPE
        | Property::GAP
        | Property::OVERFLOW
        | Property::OVERSCROLL_BEHAVIOR
        | Property::CONTAIN_INTRINSIC_SIZE
        | Property::PLACE_CONTENT
        | Property::PLACE_ITEMS
        | Property::PLACE_SELF => Way::Pair,
        Property::BORDER_TOP
        | Property::BORDER_RIGHT
        | Property::BORDER_BOTTOM
        | Property::BORDER_LEFT
        | Property::BORDER_BLOCK_START
        | Property::BORDER_BLOCK_END
        | Property::BORDER_INLINE_START
        | Property::BORDER_INLINE_END
        | Property::OUTLINE
        | Property::FLEX_FLOW
        | Property::TEXT_DECORATION
        | Property::TEXT_EMPHASIS
        | Property::TEXT_WRAP
        | Property::COLOR_ADJUST
        | Property::WEBKIT_TEXT_STROKE => Way::Any,
        Property::COLUMN_RULE_INSET_CAP
        | Property::COLUMN_RULE_INSET_JUNCTION
        | Property::ROW_RULE_INSET_CAP
        | Property::ROW_RULE_INSET_JUNCTION => Way::Pair,
        _ => Way::Own,
    }
}

/// Returns what one entry of a list looks like.
fn single(property: Property) -> &'static Node {
    match property.grammar() {
        Node::Times(inner, _, _, true) => inner,
        other => other,
    }
}

/// Reads a shorthand and adds what it sets.
pub fn expand(property: Property, reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    let longhands = property.definition().longhands;
    match way(property) {
        Way::Sides | Way::Pair => {
            let mut values = Vec::with_capacity(4);
            while values.len() < longhands.len() {
                let part = longhands[values.len()];
                match reader.longhand(part) {
                    Some(value) => values.push(value),
                    None => break,
                }
            }
            if values.is_empty() {
                return None;
            }
            for (at, part) in longhands.iter().enumerate() {
                let from = [at, at % 2, 0]
                    .into_iter()
                    .find(|from| *from < values.len());
                let mut value = values[from?].clone();
                if *part == Property::JUSTIFY_CONTENT && values.len() == 1 {
                    let is_baseline = value.items().iter().any(|item| item.is(Word::BASELINE));
                    if is_baseline {
                        value = Word::START.into();
                    }
                }
                out.push((*part, value));
            }
            Some(())
        }
        Way::Any => {
            let found = any(reader, longhands)?;
            for (part, value) in longhands.iter().zip(found) {
                out.push((*part, value.unwrap_or_else(|| part.initial())));
            }
            Some(())
        }
        Way::Own => own(property, reader, out),
    }
}

/// Reads values of properties in any order, but at least one.
fn any(reader: &mut Reader, properties: &[Property]) -> Option<Vec<Option<Value>>> {
    let mut found: Vec<Option<Value>> = vec![None; properties.len()];
    let mut count = 0;
    loop {
        let before = count;
        for (property, place) in properties.iter().zip(&mut found) {
            if place.is_none()
                && let Some(value) = reader.longhand(*property)
            {
                *place = Some(value);
                count += 1;
            }
        }
        if count == before {
            break;
        }
    }
    (count > 0).then_some(found)
}

/// Takes a slash.
fn slash(reader: &mut Reader) -> bool {
    reader.input.skip_space();
    reader.input.eat(&Token::Delim('/'))
}

/// Takes a comma.
fn comma(reader: &mut Reader) -> bool {
    reader.input.skip_space();
    reader.input.eat(&Token::Comma)
}

/// Takes a keyword.
fn word(reader: &mut Reader, word: Word) -> bool {
    let mark = reader.input.mark();
    reader.input.skip_space();
    let found = reader.input.eat_word(word);
    if !found {
        reader.input.back(mark);
    }
    found
}

/// Reports whether nothing is left.
fn is_done(reader: &mut Reader) -> bool {
    reader.input.skip_space();
    reader.input.is_done()
}

/// Reads one entry of a list.
fn entry(reader: &mut Reader, property: Property) -> Option<Vec<Value>> {
    let before = std::mem::replace(&mut reader.property, property);
    let mut items = Vec::new();
    let grammar = match single(property) {
        Node::One(parts) if property == Property::TRANSITION_PROPERTY => match parts.last() {
            Some(Node::Times(inner, ..)) => inner,
            _ => property.grammar(),
        },
        other => other,
    };
    let found = match property {
        Property::TRANSITION_PROPERTY if word(reader, Word::NONE) => {
            items.push(Word::NONE.into());
            true
        }
        _ => reader.node(grammar, &mut items),
    };
    reader.property = before;
    (found && !items.is_empty()).then_some(items)
}

/// Reads a list whose entries have values of several properties in any order.
/// Earlier properties take what more than one could.
fn layers(
    reader: &mut Reader,
    order: &[Property],
    mut extra: impl FnMut(&mut Reader, Property, &mut [Option<Vec<Value>>]) -> Option<()>,
) -> Option<Vec<Vec<Option<Vec<Value>>>>> {
    let mut all = Vec::new();
    loop {
        let mut found: Vec<Option<Vec<Value>>> = vec![None; order.len()];
        loop {
            let mut has_progress = false;
            for (at, property) in order.iter().enumerate() {
                if found[at].is_some() {
                    continue;
                }
                if let Some(items) = entry(reader, *property) {
                    found[at] = Some(items);
                    extra(reader, *property, &mut found)?;
                    has_progress = true;
                    break;
                }
            }
            if !has_progress {
                break;
            }
        }
        if found.iter().all(Option::is_none) {
            return None;
        }
        all.push(found);
        if !comma(reader) {
            return Some(all);
        }
    }
}

/// Adds the lists of properties from their entries.
fn spread(order: &[Property], all: Vec<Vec<Option<Vec<Value>>>>, out: &mut Pairs) {
    let mut columns: Vec<Vec<Vec<Value>>> = vec![Vec::with_capacity(all.len()); order.len()];
    for layer in all {
        for ((column, items), property) in columns.iter_mut().zip(layer).zip(order) {
            column.push(items.unwrap_or_else(|| property.initial().items().to_vec()));
        }
    }
    for (property, column) in order.iter().zip(columns) {
        out.push((*property, Value::list(join_layers(column))));
    }
}

/// Adds the initial values of properties.
fn reset(properties: &[Property], out: &mut Pairs) {
    out.extend(properties.iter().map(|each| (*each, each.initial())));
}

/// Reads a shorthand with rules of its own.
fn own(property: Property, reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    let longhands = property.definition().longhands;
    match property {
        Property::BORDER | Property::BORDER_BLOCK | Property::BORDER_INLINE => {
            let sides = if property == Property::BORDER { 4 } else { 2 };
            let kinds = [longhands[0], longhands[sides], longhands[sides * 2]];
            let found = any(reader, &kinds)?;
            for (at, value) in found.into_iter().enumerate() {
                let value = value.unwrap_or_else(|| kinds[at].initial());
                let all = longhands[at * sides..][..sides].iter();
                out.extend(all.map(|each| (*each, value.clone())));
            }
            reset(&longhands[sides * 3..], out);
            Some(())
        }
        Property::BORDER_RADIUS => radius(reader, longhands, out),
        Property::COLUMN_RULE | Property::ROW_RULE | Property::RULE => {
            rules::expand_rule(reader, longhands, out)
        }
        Property::RULE_WIDTH
        | Property::RULE_STYLE
        | Property::RULE_COLOR
        | Property::RULE_BREAK
        | Property::RULE_VISIBILITY_ITEMS
        | Property::COLUMN_RULE_INSET_START
        | Property::COLUMN_RULE_INSET_END
        | Property::ROW_RULE_INSET_START
        | Property::ROW_RULE_INSET_END
        | Property::RULE_INSET_START
        | Property::RULE_INSET_END => rules::expand_both(reader, longhands, out),
        Property::COLUMN_RULE_INSET | Property::ROW_RULE_INSET | Property::RULE_INSET => {
            rules::expand_inset(reader, longhands, out)
        }
        Property::RULE_INSET_CAP | Property::RULE_INSET_JUNCTION => {
            let mut pair = Vec::new();
            rules::expand_inset(reader, &[longhands[0]; 2], &mut pair)?;
            let values = pair.into_iter().map(|(_, value)| value).cycle();
            out.extend(longhands.iter().copied().zip(values));
            Some(())
        }
        Property::BORDER_IMAGE | Property::MASK_BORDER => border_image(reader, longhands, out),
        Property::BACKGROUND_POSITION => {
            let (mut across, mut down) = (Vec::new(), Vec::new());
            loop {
                let mut items = Vec::new();
                if !reader.node(
                    &Node::Value(Kind::BackgroundPosition, Range::ALL),
                    &mut items,
                ) {
                    return None;
                }
                let (first, second) = split_position(items);
                across.push(first);
                down.push(second);
                if !comma(reader) {
                    break;
                }
            }
            out.push((
                Property::BACKGROUND_POSITION_X,
                Value::list(join_layers(across)),
            ));
            out.push((
                Property::BACKGROUND_POSITION_Y,
                Value::list(join_layers(down)),
            ));
            Some(())
        }
        Property::BACKGROUND => background(reader, out),
        Property::MASK => mask(reader, out),
        Property::ANIMATION => {
            const ORDER: [Property; 8] = [
                Property::ANIMATION_DURATION,
                Property::ANIMATION_TIMING_FUNCTION,
                Property::ANIMATION_DELAY,
                Property::ANIMATION_ITERATION_COUNT,
                Property::ANIMATION_DIRECTION,
                Property::ANIMATION_FILL_MODE,
                Property::ANIMATION_PLAY_STATE,
                Property::ANIMATION_NAME,
            ];
            let all = layers(reader, &ORDER, |_, _, _| Some(()))?;
            spread(&ORDER, all, out);
            reset(&longhands[8..], out);
            Some(())
        }
        Property::ANIMATION_RANGE => animation_range(reader, out),
        Property::TRANSITION => transition(reader, out),
        Property::FLEX => flex(reader, out),
        Property::FONT => font(reader, longhands, out),
        Property::FONT_VARIANT => {
            if word(reader, Word::NORMAL) || word(reader, Word::NONE) {
                let is_none = reader.input.source(0).trim().eq_ignore_ascii_case("none");
                reset(longhands, out);
                if is_none {
                    out[0].1 = Word::NONE.into();
                }
                return Some(());
            }
            let found = any(reader, longhands)?;
            let has_plain = |value: &Value| value.is(Word::NORMAL) || value.is(Word::NONE);
            if found.iter().flatten().any(has_plain) {
                return None;
            }
            for (part, value) in longhands.iter().zip(found) {
                out.push((*part, value.unwrap_or(Word::NORMAL.into())));
            }
            Some(())
        }
        Property::FONT_SYNTHESIS => {
            let mut has = [false; 3];
            if !word(reader, Word::NONE) {
                let names = [Word::WEIGHT, Word::STYLE, Word::SMALL_CAPS];
                loop {
                    let next = (0..3).find(|at| !has[*at] && word(reader, names[*at]));
                    let Some(at) = next else { break };
                    has[at] = true;
                }
                if has == [false; 3] {
                    return None;
                }
            }
            for (part, has) in longhands.iter().zip(has) {
                out.push((*part, if has { Word::AUTO } else { Word::NONE }.into()));
            }
            Some(())
        }
        Property::LIST_STYLE => list_style(reader, longhands, out),
        Property::WHITE_SPACE => {
            const NAMES: [(Word, Word, Word); 6] = [
                (Word::NORMAL, Word::COLLAPSE, Word::WRAP),
                (Word::PRE, Word::PRESERVE, Word::NOWRAP),
                (Word::PRE_WRAP, Word::PRESERVE, Word::WRAP),
                (Word::PRE_LINE, Word::PRESERVE_BREAKS, Word::WRAP),
                (Word::NOWRAP, Word::COLLAPSE, Word::NOWRAP),
                (Word::BREAK_SPACES, Word::BREAK_SPACES, Word::WRAP),
            ];
            let start = reader.input.mark();
            for (name, collapse, wrap) in NAMES {
                if word(reader, name) && is_done(reader) {
                    out.push((longhands[0], collapse.into()));
                    out.push((longhands[1], wrap.into()));
                    out.push((longhands[2], longhands[2].initial()));
                    return Some(());
                }
                reader.input.back(start);
            }
            let found = any(reader, longhands)?;
            for (part, value) in longhands.iter().zip(found) {
                out.push((*part, value.unwrap_or_else(|| part.initial())));
            }
            Some(())
        }
        Property::TEXT_SPACING => text_spacing(reader, longhands, out),
        Property::TEXT_BOX => {
            if word(reader, Word::NORMAL) {
                reset(longhands, out);
                return Some(());
            }
            let found = any(reader, longhands)?;
            let trim = found[0].clone().unwrap_or(Word::TRIM_BOTH.into());
            out.push((longhands[0], trim));
            out.push((longhands[1], found[1].clone().unwrap_or(Word::AUTO.into())));
            Some(())
        }
        Property::CONTAINER => {
            out.push((longhands[0], reader.longhand(longhands[0])?));
            let kind = if slash(reader) {
                reader.longhand(longhands[1])?
            } else {
                Word::NORMAL.into()
            };
            out.push((longhands[1], kind));
            Some(())
        }
        Property::COLUMNS => {
            let (mut found, mut autos) = ([None, None], 0);
            while autos + found.iter().flatten().count() < 2 {
                if word(reader, Word::AUTO) {
                    autos += 1;
                    continue;
                }
                let next = (0..2).find_map(|at| {
                    if found[at].is_some() {
                        return None;
                    }
                    reader.longhand(longhands[at]).map(|value| (at, value))
                });
                let Some((at, value)) = next else { break };
                found[at] = Some(value);
            }
            if autos == 0 && found.iter().all(Option::is_none) {
                return None;
            }
            for (part, value) in longhands.iter().zip(found) {
                out.push((*part, value.unwrap_or_else(|| part.initial())));
            }
            let height = if slash(reader) {
                reader.longhand(longhands[2])?
            } else {
                longhands[2].initial()
            };
            out.push((longhands[2], height));
            out.push((longhands[3], longhands[3].initial()));
            Some(())
        }
        Property::MARKER => {
            let value = reader.longhand(longhands[0])?;
            out.extend(longhands.iter().map(|each| (*each, value.clone())));
            Some(())
        }
        Property::CORNER
        | Property::CORNER_TOP_LEFT
        | Property::CORNER_TOP_RIGHT
        | Property::CORNER_BOTTOM_RIGHT
        | Property::CORNER_BOTTOM_LEFT
        | Property::CORNER_START_START
        | Property::CORNER_START_END
        | Property::CORNER_END_START
        | Property::CORNER_END_END
        | Property::CORNER_TOP
        | Property::CORNER_BOTTOM
        | Property::CORNER_LEFT
        | Property::CORNER_RIGHT
        | Property::CORNER_BLOCK_START
        | Property::CORNER_BLOCK_END
        | Property::CORNER_INLINE_START
        | Property::CORNER_INLINE_END => corners(reader, longhands, out),
        Property::BORDER_TOP_RADIUS
        | Property::BORDER_RIGHT_RADIUS
        | Property::BORDER_BOTTOM_RADIUS
        | Property::BORDER_LEFT_RADIUS
        | Property::BORDER_BLOCK_START_RADIUS
        | Property::BORDER_BLOCK_END_RADIUS
        | Property::BORDER_INLINE_START_RADIUS
        | Property::BORDER_INLINE_END_RADIUS => {
            let radii = corner_radii(reader, longhands.len())?;
            out.extend(longhands.iter().copied().zip(radii));
            Some(())
        }
        Property::PAGE_BREAK_AFTER | Property::PAGE_BREAK_BEFORE | Property::PAGE_BREAK_INSIDE => {
            let mut items = Vec::new();
            if !reader.node(property.grammar(), &mut items) {
                return None;
            }
            let value = items.pop()?;
            let value = if value.is(Word::ALWAYS) {
                Word::PAGE.into()
            } else {
                value
            };
            out.push((longhands[0], value));
            Some(())
        }
        Property::LINE_CLAMP => {
            let mut items = Vec::new();
            if !reader.node(property.grammar(), &mut items) {
                return None;
            }
            out.extend(longhands.iter().copied().zip(clamp_parts(items)));
            Some(())
        }
        Property::WEBKIT_LINE_CLAMP => {
            let mut items = Vec::new();
            if !reader.node(property.grammar(), &mut items) {
                return None;
            }
            let value = items.pop()?;
            let [lines, ellipsis, continuing] = if value.is(Word::NONE) {
                [Word::AUTO, Word::NO_ELLIPSIS, Word::NORMAL].map(Value::from)
            } else {
                [value, Word::ELLIPSIS.into(), Word::WEBKIT_LEGACY.into()]
            };
            out.extend(longhands.iter().copied().zip([lines, ellipsis, continuing]));
            Some(())
        }
        Property::POSITION_TRY => {
            let order = reader.longhand(longhands[0]);
            out.push((longhands[1], reader.longhand(longhands[1])?));
            out.push((longhands[0], order.unwrap_or(Word::NORMAL.into())));
            Some(())
        }
        Property::SCROLL_TIMELINE | Property::VIEW_TIMELINE => {
            let mut all = Vec::new();
            loop {
                let mut found = vec![Some(entry(reader, longhands[0])?)];
                found.resize(longhands.len(), None);
                for _ in 1..longhands.len() {
                    for (at, part) in longhands.iter().enumerate().skip(1) {
                        if found[at].is_none() {
                            found[at] = entry(reader, *part);
                        }
                    }
                }
                all.push(found);
                if !comma(reader) {
                    break;
                }
            }
            spread(longhands, all, out);
            Some(())
        }
        Property::OFFSET => {
            let position = reader.longhand(Property::OFFSET_POSITION);
            let path = reader.longhand(Property::OFFSET_PATH);
            let rest = path.is_some().then(|| {
                any(
                    reader,
                    &[Property::OFFSET_DISTANCE, Property::OFFSET_ROTATE],
                )
            });
            if position.is_none() && path.is_none() {
                return None;
            }
            let mut rest = rest.flatten().unwrap_or(vec![None, None]);
            let rotate = rest.pop().flatten();
            let distance = rest.pop().flatten();
            let anchor = if slash(reader) {
                Some(reader.longhand(Property::OFFSET_ANCHOR)?)
            } else {
                None
            };
            for (part, value) in longhands
                .iter()
                .zip([position, path, distance, rotate, anchor])
            {
                out.push((*part, value.unwrap_or_else(|| part.initial())));
            }
            Some(())
        }
        Property::GRID_ROW | Property::GRID_COLUMN | Property::GRID_AREA => {
            let mut values = vec![reader.longhand(longhands[0])?];
            while values.len() < longhands.len() && slash(reader) {
                values.push(reader.longhand(longhands[values.len()])?);
            }
            for (at, part) in longhands.iter().enumerate() {
                let from = if at < values.len() {
                    at
                } else {
                    at.saturating_sub(2) % values.len()
                };
                let from = if at == 3 && values.len() < 2 { 0 } else { from };
                let is_copied = at < values.len() || matches!(values[from], Value::Name(_));
                let value = if is_copied {
                    values[from].clone()
                } else {
                    Word::AUTO.into()
                };
                out.push((*part, value));
            }
            Some(())
        }
        Property::GRID_TEMPLATE => grid_template(reader, out),
        Property::GRID => grid(reader, out),
        _ => None,
    }
}

/// Reads `text-spacing`: one word for both longhands, or a value for one or
/// both in any order, where `normal` is a value of either.
fn text_spacing(reader: &mut Reader, longhands: &[Property], out: &mut Pairs) -> Option<()> {
    const NAMES: [(Word, Word, Word); 2] = [
        (Word::NONE, Word::SPACE_ALL, Word::NO_AUTOSPACE),
        (Word::AUTO, Word::AUTO, Word::AUTO),
    ];
    for (name, trim, space) in NAMES {
        if word(reader, name) {
            out.push((longhands[0], trim.into()));
            out.push((longhands[1], space.into()));
            return Some(());
        }
    }
    let (mut found, mut normals) = ([None, None], 0);
    while normals + found.iter().flatten().count() < 2 {
        if word(reader, Word::NORMAL) {
            normals += 1;
            continue;
        }
        let next = (0..2).find_map(|at| {
            if found[at].is_some() {
                return None;
            }
            reader.longhand(longhands[at]).map(|value| (at, value))
        });
        let Some((at, value)) = next else { break };
        if value.is(Word::AUTO) {
            return None;
        }
        found[at] = Some(value);
    }
    if normals == 0 && found.iter().all(Option::is_none) {
        return None;
    }
    for (part, value) in longhands.iter().zip(found) {
        out.push((*part, value.unwrap_or(Word::NORMAL.into())));
    }
    Some(())
}

/// Writes `text-spacing`, if it can stand for the values of its longhands.
fn text_spacing_text(trim: &Value, space: &Value) -> Option<String> {
    let is = |value: &Value, word: Word| value.is(word);
    match (is(trim, Word::AUTO), is(space, Word::AUTO)) {
        (true, true) => return Some("auto".to_owned()),
        (false, false) => {}
        _ => return None,
    }
    Some(
        if is(trim, Word::SPACE_ALL) && is(space, Word::NO_AUTOSPACE) {
            "none".to_owned()
        } else if is(space, Word::NORMAL) {
            trim.to_string()
        } else if is(trim, Word::NORMAL) {
            space.to_string()
        } else {
            format!("{trim} {space}")
        },
    )
}

/// Reads the radii of `count` corners: the horizontal ones, and the vertical
/// ones after a slash. A single corner can have both without one. Returns the
/// value of each corner.
fn corner_radii(reader: &mut Reader, count: usize) -> Option<Vec<Value>> {
    let length = Node::Value(Kind::LengthPercentage, Range(0.0, f64::INFINITY));
    let read = |reader: &mut Reader, most: usize| {
        let mut found = Vec::new();
        while found.len() < most && reader.node(&length, &mut found) {}
        found
    };
    let mut across = read(reader, count.max(2));
    if across.is_empty() {
        return None;
    }
    let down = if slash(reader) {
        let down = read(reader, count);
        if down.is_empty() || count == 1 && across.len() > 1 {
            return None;
        }
        down
    } else if count == 1 && across.len() > 1 {
        across.split_off(1)
    } else {
        across.clone()
    };
    let pick = |list: &[Value], at: usize| {
        let from = [at, at % 2, 0].into_iter().find(|from| *from < list.len());
        list[from.unwrap_or(0)].clone()
    };
    let radius = |at: usize| {
        let (one, other) = (pick(&across, at), pick(&down, at));
        if one == other {
            one
        } else {
            Value::list(vec![one, other])
        }
    };
    Some((0..count).map(radius).collect())
}

/// Reads `corner` or one of its parts: shapes and radii in either order.
/// `longhands` are the shapes of the corners and then their radii.
fn corners(reader: &mut Reader, longhands: &[Property], out: &mut Pairs) -> Option<()> {
    let (shape_parts, radius_parts) = longhands.split_at(longhands.len() / 2);
    let count = shape_parts.len();
    let (mut shapes, mut radii) = (Vec::new(), None);
    loop {
        if radii.is_none() {
            let mark = reader.input.mark();
            if let Some(found) = corner_radii(reader, count) {
                radii = Some(found);
                continue;
            }
            reader.input.back(mark);
        }
        if shapes.is_empty() {
            while shapes.len() < count
                && let Some(shape) = reader.longhand(shape_parts[shapes.len()])
            {
                shapes.push(shape);
            }
            if !shapes.is_empty() {
                continue;
            }
        }
        break;
    }
    if shapes.is_empty() && radii.is_none() {
        return None;
    }
    for (at, part) in shape_parts.iter().enumerate() {
        let from = [at, at % 2, 0]
            .into_iter()
            .find(|from| *from < shapes.len());
        let shape = from.map_or_else(|| part.initial(), |from| shapes[from].clone());
        out.push((*part, shape));
    }
    let radii = radii.unwrap_or_else(|| vec![Value::ZERO; count]);
    out.extend(radius_parts.iter().copied().zip(radii));
    Some(())
}

/// Writes the radii of corners the way `border-radius` does.
fn radii_text(radii: &[Value]) -> String {
    if let [one] = radii {
        return one.to_string();
    }
    let part = |at: usize| {
        let pick = |value: &Value| {
            let items = value.items();
            items.get(at).unwrap_or(&items[0]).clone()
        };
        let mut items: Vec<Value> = radii.iter().map(pick).collect();
        shorten_sides(&mut items);
        Value::list(items)
    };
    let (across, down) = (part(0), part(1));
    if across == down {
        across.to_string()
    } else {
        format!("{across} / {down}")
    }
}

/// Writes `corner` or one of its parts from the shapes and radii of its
/// corners, leaving out shapes that are all round and radii that are all
/// nothing.
fn contract_corners(values: &[Value]) -> String {
    let (shapes, radii) = values.split_at(values.len() / 2);
    let is_round = shapes
        .iter()
        .all(|shape| matches!(shape.to_string().as_str(), "round" | "superellipse(1)"));
    let mut parts = Vec::new();
    if !is_round {
        let mut shapes = shapes.to_vec();
        shorten_sides(&mut shapes);
        parts.push(Value::list(shapes).to_string());
    }
    if radii.iter().any(|radius| *radius != Value::ZERO) {
        parts.push(radii_text(radii));
    }
    if parts.is_empty() {
        "0px".to_owned()
    } else {
        parts.join(" ")
    }
}

/// Splits a position into its horizontal and vertical part.
fn split_position(mut items: Vec<Value>) -> (Vec<Value>, Vec<Value>) {
    let is_down = |item: &Value| {
        matches!(
            item.word(),
            Some(Word::TOP | Word::BOTTOM | Word::Y_START | Word::Y_END)
        )
    };
    let at = match items.len() {
        2 => 1,
        3 if is_down(&items[1]) => 1,
        _ => 2,
    };
    let second = items.split_off(at);
    (items, second)
}

/// Reads `border-radius`.
fn radius(reader: &mut Reader, longhands: &[Property], out: &mut Pairs) -> Option<()> {
    let range = Range(0.0, f64::INFINITY);
    let read = |reader: &mut Reader| {
        let mut values = Vec::with_capacity(4);
        while values.len() < 4 {
            let mut items = Vec::new();
            if !reader.node(&Node::Value(Kind::LengthPercentage, range), &mut items) {
                break;
            }
            values.append(&mut items);
        }
        (!values.is_empty()).then_some(values)
    };
    let across = read(reader)?;
    let down = if slash(reader) {
        read(reader)?
    } else {
        across.clone()
    };
    let pick = |values: &[Value], at: usize| {
        let from = [at, at % 2, 0]
            .into_iter()
            .find(|from| *from < values.len());
        values[from.unwrap_or(0)].clone()
    };
    for (at, part) in longhands.iter().enumerate() {
        let mut items = vec![pick(&across, at), pick(&down, at)];
        shorten_sides(&mut items);
        out.push((*part, Value::list(items)));
    }
    Some(())
}

/// Reads `border-image` or `mask-border`.
fn border_image(reader: &mut Reader, longhands: &[Property], out: &mut Pairs) -> Option<()> {
    let mut found: Vec<Option<Value>> = vec![None; longhands.len()];
    loop {
        let mut has_progress = false;
        for at in 0..longhands.len() {
            if found[at].is_some() || at == 2 || at == 3 {
                continue;
            }
            let Some(value) = reader.longhand(longhands[at]) else {
                continue;
            };
            found[at] = Some(value);
            has_progress = true;
            if at == 1 && slash(reader) {
                found[2] = reader.longhand(longhands[2]);
                if slash(reader) {
                    found[3] = Some(reader.longhand(longhands[3])?);
                } else if found[2].is_none() {
                    return None;
                }
            }
        }
        if !has_progress {
            break;
        }
    }
    if found.iter().all(Option::is_none) {
        return None;
    }
    for (part, value) in longhands.iter().zip(found) {
        out.push((*part, value.unwrap_or_else(|| part.initial())));
    }
    Some(())
}

/// Reads the size after a slash.
fn size_after(reader: &mut Reader, size: Property) -> Option<Option<Vec<Value>>> {
    let mark = reader.input.mark();
    if slash(reader) {
        return entry(reader, size).map(Some);
    }
    reader.input.back(mark);
    Some(None)
}

/// Reads `background`.
fn background(reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    const PARTS: [Property; 8] = [
        Property::BACKGROUND_IMAGE,
        Property::BACKGROUND_POSITION_X,
        Property::BACKGROUND_POSITION_Y,
        Property::BACKGROUND_SIZE,
        Property::BACKGROUND_REPEAT,
        Property::BACKGROUND_ATTACHMENT,
        Property::BACKGROUND_ORIGIN,
        Property::BACKGROUND_CLIP,
    ];
    let mut all = Vec::new();
    let mut color = None;
    loop {
        if color.is_some() {
            return None;
        }
        let mut found: Vec<Option<Vec<Value>>> = vec![None; PARTS.len()];
        let mut has_any = false;
        loop {
            let mut has_progress = false;
            for at in [0, 1, 4, 5, 6, 7] {
                if found[at].is_some() && !(at == 7 && found[7] == found[6]) {
                    continue;
                }
                if at == 1 {
                    let mut items = Vec::new();
                    let node = Node::Value(Kind::BackgroundPosition, Range::ALL);
                    if !reader.node(&node, &mut items) {
                        continue;
                    }
                    let (across, down) = split_position(items);
                    (found[1], found[2]) = (Some(across), Some(down));
                    found[3] = size_after(reader, Property::BACKGROUND_SIZE)?;
                } else {
                    let Some(items) = entry(reader, PARTS[at]) else {
                        continue;
                    };
                    if at == 6 {
                        found[7].get_or_insert_with(|| items.clone());
                    }
                    found[at] = Some(items);
                }
                has_progress = true;
            }
            if color.is_none()
                && let Some(value) = reader.longhand(Property::BACKGROUND_COLOR)
            {
                color = Some(value);
                has_progress = true;
            }
            if !has_progress {
                break;
            }
            has_any = true;
        }
        if !has_any {
            return None;
        }
        all.push(found);
        if !comma(reader) {
            break;
        }
    }
    spread(&PARTS, all, out);
    let color = color.unwrap_or_else(|| Property::BACKGROUND_COLOR.initial());
    out.push((Property::BACKGROUND_COLOR, color));
    Some(())
}

/// Reads `mask`.
fn mask(reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    const PARTS: [Property; 8] = [
        Property::MASK_IMAGE,
        Property::MASK_POSITION,
        Property::MASK_REPEAT,
        Property::MASK_ORIGIN,
        Property::MASK_CLIP,
        Property::MASK_COMPOSITE,
        Property::MASK_MODE,
        Property::MASK_SIZE,
    ];
    let mut all = Vec::new();
    loop {
        let mut found: Vec<Option<Vec<Value>>> = vec![None; PARTS.len()];
        let mut has_clip = false;
        let mut has_any = false;
        loop {
            let mut has_progress = false;
            for at in 0..7 {
                let is_set = if at == 4 {
                    has_clip
                } else {
                    found[at].is_some()
                };
                if is_set {
                    continue;
                }
                let Some(items) = entry(reader, PARTS[at]) else {
                    continue;
                };
                match at {
                    1 => found[7] = size_after(reader, Property::MASK_SIZE)?,
                    3 if !has_clip => found[4] = Some(items.clone()),
                    4 => has_clip = true,
                    _ => {}
                }
                found[at] = Some(items);
                has_progress = true;
            }
            if !has_progress {
                break;
            }
            has_any = true;
        }
        if !has_any {
            return None;
        }
        all.push(found);
        if !comma(reader) {
            break;
        }
    }
    spread(&PARTS, all, out);
    reset(Property::MASK_BORDER.definition().longhands, out);
    Some(())
}

/// Reads `animation-range`.
fn animation_range(reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    let parts = [
        Property::ANIMATION_RANGE_START,
        Property::ANIMATION_RANGE_END,
    ];
    let mut all = Vec::new();
    loop {
        let start = entry(reader, parts[0])?;
        let end = entry(reader, parts[1]).or_else(|| {
            let is_named = start[0].word().is_some_and(|word| word != Word::NORMAL);
            is_named.then(|| vec![start[0].clone()])
        });
        all.push(vec![Some(start), end]);
        if !comma(reader) {
            break;
        }
    }
    spread(&parts, all, out);
    Some(())
}

/// Reads `transition`.
fn transition(reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    const PARTS: [Property; 5] = [
        Property::TRANSITION_DURATION,
        Property::TRANSITION_TIMING_FUNCTION,
        Property::TRANSITION_DELAY,
        Property::TRANSITION_BEHAVIOR,
        Property::TRANSITION_PROPERTY,
    ];
    let all = layers(reader, &PARTS, |_, _, _| Some(()))?;
    let is_none = |layer: &Vec<Option<Vec<Value>>>| {
        layer[4]
            .as_ref()
            .is_some_and(|items| items[0].is(Word::NONE))
    };
    if all.len() > 1 && all.iter().any(is_none) {
        return None;
    }
    spread(&PARTS, all, out);
    Some(())
}

/// Reads `flex`.
fn flex(reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    let parts = [
        Property::FLEX_GROW,
        Property::FLEX_SHRINK,
        Property::FLEX_BASIS,
    ];
    if word(reader, Word::NONE) {
        let values = [Value::Number(0.0), Value::Number(0.0), Word::AUTO.into()];
        out.extend(parts.into_iter().zip(values));
        return Some(());
    }
    let mut grow = None;
    let mut shrink = None;
    let mut basis = None;
    loop {
        if grow.is_none()
            && let Some(value) = reader.longhand(parts[0])
        {
            grow = Some(value);
            shrink = reader.longhand(parts[1]);
        } else if basis.is_none()
            && let Some(value) = reader.longhand(parts[2])
        {
            basis = Some(value);
        } else {
            break;
        }
    }
    if grow.is_none() && basis.is_none() {
        return None;
    }
    let one = || Value::Number(1.0);
    out.push((parts[0], grow.unwrap_or_else(one)));
    out.push((parts[1], shrink.unwrap_or_else(one)));
    out.push((parts[2], basis.unwrap_or(Value::Percent(0.0))));
    Some(())
}

/// Reads `font`.
fn font(reader: &mut Reader, longhands: &[Property], out: &mut Pairs) -> Option<()> {
    let start = reader.input.mark();
    reader.input.skip_space();
    let system = [
        Word::CAPTION,
        Word::ICON,
        Word::MENU,
        Word::MESSAGE_BOX,
        Word::SMALL_CAPTION,
        Word::STATUS_BAR,
    ];
    let is_system = reader
        .input
        .word()
        .is_some_and(|word| system.contains(&word));
    reset(longhands, out);
    let mut set = |property: Property, value: Value| {
        for (part, place) in out.iter_mut() {
            if *part == property {
                *place = value;
                return;
            }
        }
    };
    if is_system && is_done(reader) {
        set(Property::FONT_SIZE, Value::Size(40.0 / 3.0, Unit::Px));
        set(Property::FONT_FAMILY, Word::SYSTEM_UI.into());
        return Some(());
    }
    reader.input.back(start);
    let kinds = [
        Property::FONT_STYLE,
        Property::FONT_VARIANT_CAPS,
        Property::FONT_WEIGHT,
        Property::FONT_WIDTH,
    ];
    let mut found = [false; 4];
    let mut normals = 0;
    loop {
        if word(reader, Word::NORMAL) {
            normals += 1;
            continue;
        }
        let mut has_progress = false;
        for (at, kind) in kinds.iter().enumerate() {
            if found[at] {
                continue;
            }
            let mark = reader.input.mark();
            if word(reader, Word::NORMAL) {
                reader.input.back(mark);
                break;
            }
            let Some(value) = reader.longhand(*kind) else {
                continue;
            };
            let is_fine = match at {
                1 => value.is(Word::SMALL_CAPS),
                3 => value.word().is_some(),
                _ => true,
            };
            if !is_fine {
                reader.input.back(mark);
                continue;
            }
            set(*kind, value);
            found[at] = true;
            has_progress = true;
        }
        if !has_progress {
            break;
        }
    }
    if normals + found.iter().filter(|found| **found).count() > 4 {
        return None;
    }
    set(Property::FONT_SIZE, reader.longhand(Property::FONT_SIZE)?);
    if slash(reader) {
        set(
            Property::LINE_HEIGHT,
            reader.longhand(Property::LINE_HEIGHT)?,
        );
    }
    set(
        Property::FONT_FAMILY,
        reader.longhand(Property::FONT_FAMILY)?,
    );
    Some(())
}

/// Reads `list-style`.
fn list_style(reader: &mut Reader, longhands: &[Property], out: &mut Pairs) -> Option<()> {
    let (mut place, mut image, mut kind) = (None, None, None);
    let mut nones = 0;
    loop {
        if nones < 2 && word(reader, Word::NONE) {
            nones += 1;
        } else if place.is_none()
            && let Some(value) = reader.longhand(longhands[0])
        {
            place = Some(value);
        } else if image.is_none()
            && let Some(value) = reader.longhand(longhands[1])
        {
            image = Some(value);
        } else if kind.is_none()
            && let Some(value) = reader.longhand(longhands[2])
        {
            kind = Some(value);
        } else {
            break;
        }
    }
    let free = usize::from(image.is_none()) + usize::from(kind.is_none());
    if nones > free || nones == 0 && free == 2 && place.is_none() {
        return None;
    }
    if nones > 0 {
        image.get_or_insert(Word::NONE.into());
        kind.get_or_insert(Word::NONE.into());
    }
    for (part, value) in longhands.iter().zip([place, image, kind]) {
        out.push((*part, value.unwrap_or_else(|| part.initial())));
    }
    Some(())
}

/// Returns what `max-lines`, `block-ellipsis` and `continue` are for the parts
/// of a `line-clamp`.
fn clamp_parts(items: Vec<Value>) -> [Value; 3] {
    if items.first().is_some_and(|item| item.is(Word::NONE)) {
        return [Word::AUTO, Word::NO_ELLIPSIS, Word::NORMAL].map(Value::from);
    }
    let has = |word: Word| items.iter().any(|item| item.is(word));
    let continuing = if has(Word::WEBKIT_LEGACY) {
        Word::WEBKIT_LEGACY
    } else {
        Word::COLLAPSE
    };
    let has_auto = has(Word::AUTO);
    let (mut lines, mut ellipsis) = (Vec::new(), None);
    for item in items {
        match item {
            Value::Word(Word::AUTO | Word::WEBKIT_LEGACY) => {}
            Value::Word(_) | Value::Text(_) => ellipsis = Some(item),
            _ => lines.push(item),
        }
    }
    if has_auto || lines.is_empty() {
        lines.push(Word::AUTO.into());
    }
    let ellipsis = ellipsis.unwrap_or(Word::ELLIPSIS.into());
    [Value::list(lines), ellipsis, continuing.into()]
}

/// Writes `line-clamp` as short as it can be, if it can stand for the values of
/// its longhands.
fn clamp_text(values: &[Value]) -> Option<String> {
    let [lines, ellipsis, continuing] = values else {
        return None;
    };
    let is_auto = lines.is(Word::AUTO);
    let ending = match continuing.word()? {
        Word::NORMAL => {
            return (is_auto && ellipsis.is(Word::NO_ELLIPSIS)).then(|| "none".to_owned());
        }
        Word::COLLAPSE => "",
        Word::WEBKIT_LEGACY => " -webkit-legacy",
        _ => return None,
    };
    let is_usual = ellipsis.is(Word::ELLIPSIS);
    let is_bare = is_auto && ellipsis.is(Word::NO_ELLIPSIS);
    let mut text = String::new();
    if !is_bare {
        text = lines.to_string();
    }
    if !is_usual {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&ellipsis.to_string());
    }
    Some(text + ending)
}

/// Reads `grid-template`.
fn grid_template(reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    let start = reader.input.mark();
    if word(reader, Word::NONE) && is_done(reader) {
        reset(Property::GRID_TEMPLATE.definition().longhands, out);
        return Some(());
    }
    reader.input.back(start);
    if let Some(rows) = reader.longhand(Property::GRID_TEMPLATE_ROWS)
        && slash(reader)
    {
        let columns = reader.longhand(Property::GRID_TEMPLATE_COLUMNS)?;
        out.push((Property::GRID_TEMPLATE_ROWS, rows));
        out.push((Property::GRID_TEMPLATE_COLUMNS, columns));
        out.push((Property::GRID_TEMPLATE_AREAS, Word::NONE.into()));
        return Some(());
    }
    reader.input.back(start);
    let names = Node::Type(type_number("line-names"));
    let size = Node::Type(type_number("track-size"));
    let text = Node::Value(Kind::Text, Range::ALL);
    let mut areas = Vec::new();
    let mut rows: Vec<Value> = Vec::new();
    loop {
        let mut before = Vec::new();
        let has_names = reader.node(&names, &mut before);
        let mark = areas.len();
        if !reader.node(&text, &mut areas) {
            if has_names {
                return None;
            }
            break;
        }
        debug_assert_eq!(areas.len(), mark + 1);
        push_names(&mut rows, before);
        if !reader.node(&size, &mut rows) {
            rows.push(Word::AUTO.into());
        }
        let mut after = Vec::new();
        if reader.node(&names, &mut after) {
            push_names(&mut rows, after);
        }
    }
    if areas.is_empty() || !crate::areas::is_valid(&areas) {
        return None;
    }
    crate::areas::tidy(&mut areas);
    crate::parse::drop_empty_names(&mut rows);
    let columns = if slash(reader) {
        let list = Node::Type(type_number("explicit-track-list"));
        let before = std::mem::replace(&mut reader.property, Property::GRID_TEMPLATE_COLUMNS);
        let mut items = Vec::new();
        let found = reader.node(&list, &mut items);
        reader.property = before;
        if !found {
            return None;
        }
        crate::parse::drop_empty_names(&mut items);
        Value::list(items)
    } else {
        Word::NONE.into()
    };
    out.push((Property::GRID_TEMPLATE_ROWS, Value::list(rows)));
    out.push((Property::GRID_TEMPLATE_COLUMNS, columns));
    out.push((Property::GRID_TEMPLATE_AREAS, Value::list(areas)));
    Some(())
}

/// Adds the names of a line, together with those that are there already.
fn push_names(rows: &mut Vec<Value>, mut names: Vec<Value>) {
    if rows.last() == Some(&Value::Mark(']')) && !names.is_empty() {
        rows.pop();
        names.remove(0);
    }
    rows.append(&mut names);
}

/// Returns the number of a type.
fn type_number(name: &str) -> usize {
    let types = &crate::generated::TYPES;
    let place = types.binary_search_by(|(known, _)| (*known).cmp(name));
    place.expect("the type is there")
}

/// Reads `auto-flow` and `dense` in any order.
fn auto_flow(reader: &mut Reader) -> Option<bool> {
    let dense = word(reader, Word::DENSE);
    if !word(reader, Word::AUTO_FLOW) {
        return None;
    }
    Some(dense || word(reader, Word::DENSE))
}

/// Reads `grid`.
fn grid(reader: &mut Reader, out: &mut Pairs) -> Option<()> {
    let start = reader.input.mark();
    let length = out.len();
    if grid_template(reader, out).is_some() && is_done(reader) {
        reset(&Property::GRID.definition().longhands[3..], out);
        return Some(());
    }
    out.truncate(length);
    reader.input.back(start);
    let flow = |direction: Word, is_dense: bool| {
        if !is_dense {
            return direction.into();
        }
        if direction == Word::ROW {
            return Word::DENSE.into();
        }
        Value::list(vec![direction.into(), Word::DENSE.into()])
    };
    let none = || Value::Word(Word::NONE);
    let auto = || Value::Word(Word::AUTO);
    if let Some(is_dense) = auto_flow(reader) {
        let rows = reader.longhand(Property::GRID_AUTO_ROWS);
        if !slash(reader) {
            return None;
        }
        let columns = reader.longhand(Property::GRID_TEMPLATE_COLUMNS)?;
        out.push((Property::GRID_TEMPLATE_ROWS, none()));
        out.push((Property::GRID_TEMPLATE_COLUMNS, columns));
        out.push((Property::GRID_AUTO_ROWS, rows.unwrap_or_else(auto)));
        out.push((Property::GRID_AUTO_COLUMNS, auto()));
        out.push((Property::GRID_AUTO_FLOW, flow(Word::ROW, is_dense)));
    } else {
        reader.input.back(start);
        let rows = reader.longhand(Property::GRID_TEMPLATE_ROWS)?;
        if !slash(reader) {
            return None;
        }
        let is_dense = auto_flow(reader)?;
        let columns = reader.longhand(Property::GRID_AUTO_COLUMNS);
        out.push((Property::GRID_TEMPLATE_ROWS, rows));
        out.push((Property::GRID_TEMPLATE_COLUMNS, none()));
        out.push((Property::GRID_AUTO_ROWS, auto()));
        out.push((Property::GRID_AUTO_COLUMNS, columns.unwrap_or_else(auto)));
        out.push((Property::GRID_AUTO_FLOW, flow(Word::COLUMN, is_dense)));
    }
    out.push((Property::GRID_TEMPLATE_AREAS, none()));
    Some(())
}

/// Writes a shorthand from the values it sets. Nothing is returned if there is
/// no way to write them that way.
pub fn contract(property: Property, get: &dyn Fn(Property) -> Option<Value>) -> Option<String> {
    let longhands = property.longhands();
    if property == Property::ALL {
        let mut all = everything();
        let first = get(all.next()?)?;
        let is_same = first.word().is_some_and(Word::is_global)
            && all.all(|each| get(each).as_ref() == Some(&first));
        return is_same.then(|| first.to_string());
    }
    let values: Vec<Value> = longhands
        .iter()
        .map(|each| get(*each))
        .collect::<Option<_>>()?;
    if let Value::Part(from, raw) = &values[0] {
        let is_same = *from == property
            && values.iter().all(|value| {
                matches!(value, Value::Part(_, other) if std::rc::Rc::ptr_eq(other, raw) || other == raw)
            });
        return is_same.then(|| raw.text.clone());
    }
    let is_open = |value: &Value| {
        matches!(value, Value::Part(..) | Value::Raw(_))
            || value.word().is_some_and(Word::is_global)
    };
    if values.iter().any(is_open) {
        let is_same = values[0].word().is_some_and(Word::is_global)
            && values.iter().all(|value| *value == values[0]);
        return is_same.then(|| values[0].to_string());
    }
    match way(property) {
        Way::Sides => {
            let mut items = values;
            shorten_sides(&mut items);
            Some(Value::list(items).to_string())
        }
        Way::Pair => {
            let mut items = values;
            if items[0] == items[1] {
                items.pop();
            }
            Some(Value::list(items).to_string())
        }
        Way::Any if property == Property::OUTLINE => {
            let turned: Vec<Property> = longhands.iter().rev().copied().collect();
            let values: Vec<Value> = values.into_iter().rev().collect();
            Some(some(&turned, &values))
        }
        Way::Any => Some(some(longhands, &values)),
        Way::Own => contract_own(property, longhands, values),
    }
}

/// Writes the values that are not the initial ones, or the first of all.
fn some(properties: &[Property], values: &[Value]) -> String {
    let pairs = properties.iter().zip(values);
    let kept: Vec<Value> = pairs
        .filter(|(property, value)| **value != property.initial())
        .map(|(_, value)| value.clone())
        .collect();
    if kept.is_empty() {
        values[0].to_string()
    } else {
        kept.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Returns the entries of lists, or nothing if they do not have the same
/// length.
fn rows(values: &[Value]) -> Option<Vec<Vec<Value>>> {
    let lists: Vec<Vec<Value>> = values
        .iter()
        .map(|value| {
            value
                .layers()
                .map(|layer| Value::list(layer.to_vec()))
                .collect()
        })
        .collect();
    let count = lists[0].len();
    if lists.iter().any(|list| list.len() != count) {
        return None;
    }
    let row = |at: usize| lists.iter().map(|list| list[at].clone()).collect();
    Some((0..count).map(row).collect())
}

/// Writes a shorthand with rules of its own.
fn contract_own(property: Property, longhands: &[Property], values: Vec<Value>) -> Option<String> {
    let is_initial = |at: usize| values[at] == longhands[at].initial();
    match property {
        Property::COLUMN_RULE | Property::ROW_RULE | Property::RULE => {
            rules::contract_rule(&values)
        }
        Property::RULE_WIDTH
        | Property::RULE_STYLE
        | Property::RULE_COLOR
        | Property::RULE_BREAK
        | Property::RULE_VISIBILITY_ITEMS
        | Property::COLUMN_RULE_INSET_START
        | Property::COLUMN_RULE_INSET_END
        | Property::ROW_RULE_INSET_START
        | Property::ROW_RULE_INSET_END
        | Property::RULE_INSET_START
        | Property::RULE_INSET_END => rules::contract_both(&values),
        Property::COLUMN_RULE_INSET | Property::ROW_RULE_INSET | Property::RULE_INSET => {
            rules::contract_inset(&values)
        }
        Property::BORDER | Property::BORDER_BLOCK | Property::BORDER_INLINE => {
            let sides = if property == Property::BORDER { 4 } else { 2 };
            let has_rest = (sides * 3..values.len()).any(|at| !is_initial(at));
            let groups = values[..sides * 3].chunks(sides);
            let mut is_even = groups.map(|group| group.iter().all(|value| *value == group[0]));
            if has_rest || !is_even.all(|even| even) {
                return None;
            }
            let kinds = [longhands[0], longhands[sides], longhands[sides * 2]];
            let picked = [0, sides, sides * 2].map(|at| values[at].clone());
            Some(some(&kinds, &picked))
        }
        Property::BORDER_RADIUS => {
            let part = |at: usize| -> Vec<Value> {
                let pick = |value: &Value| {
                    let items = value.items();
                    items.get(at).unwrap_or(&items[0]).clone()
                };
                let mut items: Vec<Value> = values.iter().map(pick).collect();
                shorten_sides(&mut items);
                items
            };
            let (across, down) = (Value::list(part(0)), Value::list(part(1)));
            Some(if across == down {
                across.to_string()
            } else {
                format!("{across} / {down}")
            })
        }
        Property::BORDER_IMAGE | Property::MASK_BORDER => {
            let mut parts = Vec::new();
            if !is_initial(0) {
                parts.push(values[0].to_string());
            }
            let has_rest = !is_initial(2) || !is_initial(3);
            if !is_initial(1) || has_rest {
                let mut text = values[1].to_string();
                if has_rest {
                    text.push_str(" /");
                    if !is_initial(2) {
                        text.push_str(&format!(" {}", values[2]));
                    }
                    if !is_initial(3) {
                        text.push_str(&format!(" / {}", values[3]));
                    }
                }
                parts.push(text);
            }
            for at in 4..values.len() {
                if !is_initial(at) {
                    parts.push(values[at].to_string());
                }
            }
            if parts.is_empty() {
                parts.push("none".to_owned());
            }
            Some(parts.join(" "))
        }
        Property::BACKGROUND_POSITION => {
            let rows = rows(&values)?;
            let text = |row: &Vec<Value>| format!("{} {}", row[0], row[1]);
            Some(rows.iter().map(text).collect::<Vec<_>>().join(", "))
        }
        Property::BACKGROUND => contract_background(&values),
        Property::MASK => contract_mask(longhands, &values),
        Property::ANIMATION => {
            if (8..values.len()).any(|at| !is_initial(at)) {
                return None;
            }
            let rows = rows(&values[..8])?;
            let layer = |row: &Vec<Value>| {
                let mut shown: Vec<bool> = (0..8)
                    .map(|at| row[at] != longhands[at].initial())
                    .collect();
                if shown[2] {
                    shown[0] = true;
                }
                let name = row[7].to_string();
                for at in 1..7 {
                    shown[at] |= shown[7] && parse_longhand(longhands[at], &name).is_some();
                }
                let texts = (0..8).filter(|at| shown[*at]).map(|at| match at {
                    0 if row[0].is(Word::AUTO) => "0s".to_owned(),
                    _ => row[at].to_string(),
                });
                let text = texts.collect::<Vec<_>>().join(" ");
                if text.is_empty() {
                    "none".to_owned()
                } else {
                    text
                }
            };
            Some(rows.iter().map(layer).collect::<Vec<_>>().join(", "))
        }
        Property::TRANSITION => {
            let rows = rows(&values)?;
            let layer = |row: &Vec<Value>| {
                let mut shown: Vec<bool> = (0..5)
                    .map(|at| row[at] != longhands[at].initial())
                    .collect();
                if shown[3] {
                    shown[1] = true;
                }
                let texts = (0..5).filter(|at| shown[*at]).map(|at| row[at].to_string());
                let text = texts.collect::<Vec<_>>().join(" ");
                if text.is_empty() {
                    "all".to_owned()
                } else {
                    text
                }
            };
            Some(rows.iter().map(layer).collect::<Vec<_>>().join(", "))
        }
        Property::ANIMATION_RANGE | Property::SCROLL_TIMELINE | Property::VIEW_TIMELINE => {
            let rows = rows(&values)?;
            let layer = |row: &Vec<Value>| {
                let is_range = property == Property::ANIMATION_RANGE;
                let plain = |value: &Value, usual: f64| match value.items() {
                    [name, Value::Percent(offset)] if is_range && *offset == usual => name.clone(),
                    _ => value.clone(),
                };
                let start = plain(&row[0], 0.0);
                let mut text = start.to_string();
                for (at, value) in row.iter().enumerate().skip(1) {
                    let value = plain(value, 100.0);
                    let named = start.items()[0]
                        .word()
                        .is_some_and(|word| word != Word::NORMAL);
                    let is_usual = match (is_range, named) {
                        (true, true) => value == start.items()[0],
                        (true, false) => {
                            value == Value::Percent(100.0)
                                || value == longhands[at].initial()
                                || matches!(value.items(), [only] if only.is(Word::NORMAL))
                        }
                        (false, _) => value == longhands[at].initial(),
                    };
                    if !is_usual {
                        text.push_str(&format!(" {value}"));
                    }
                }
                text
            };
            Some(rows.iter().map(layer).collect::<Vec<_>>().join(", "))
        }
        Property::FLEX => Some(format!("{} {} {}", values[0], values[1], values[2])),
        Property::FONT => contract_font(longhands, &values),
        Property::FONT_VARIANT => {
            let is_plain = |at: usize| values[at].is(Word::NORMAL);
            if values[0].is(Word::NONE) {
                return (1..values.len()).all(is_plain).then(|| "none".to_owned());
            }
            Some(some(longhands, &values))
        }
        Property::FONT_SYNTHESIS => {
            let names = ["weight", "style", "small-caps"];
            let kept = names
                .iter()
                .zip(&values)
                .filter(|(_, value)| value.is(Word::AUTO));
            let text = kept.map(|(name, _)| *name).collect::<Vec<_>>().join(" ");
            Some(if text.is_empty() {
                "none".to_owned()
            } else {
                text
            })
        }
        Property::LIST_STYLE => {
            if values[1].is(Word::NONE) && values[2].is(Word::NONE) {
                return Some(if is_initial(0) {
                    "none".to_owned()
                } else {
                    format!("{} none", values[0])
                });
            }
            Some(some(longhands, &values))
        }
        Property::TEXT_SPACING => text_spacing_text(&values[0], &values[1]),
        Property::WHITE_SPACE if !is_initial(2) => Some(some(longhands, &values)),
        Property::WHITE_SPACE => {
            let name = match (values[0].word()?, values[1].word()?) {
                (Word::COLLAPSE, Word::WRAP) => "normal",
                (Word::PRESERVE, Word::NOWRAP) => "pre",
                (Word::PRESERVE, Word::WRAP) => "pre-wrap",
                (Word::PRESERVE_BREAKS, Word::WRAP) => "pre-line",
                (Word::COLLAPSE, Word::NOWRAP) => "nowrap",
                (Word::BREAK_SPACES, Word::WRAP) => "break-spaces",
                _ => return Some(some(longhands, &values)),
            };
            Some(name.to_owned())
        }
        Property::TEXT_BOX => {
            if is_initial(0) && is_initial(1) {
                return Some("normal".to_owned());
            }
            if values[0].is(Word::TRIM_BOTH) && !is_initial(1) {
                return Some(values[1].to_string());
            }
            if is_initial(0) {
                return Some(format!("none {}", values[1]));
            }
            Some(some(longhands, &values))
        }
        Property::CONTAINER => Some(if is_initial(1) {
            values[0].to_string()
        } else {
            format!("{} / {}", values[0], values[1])
        }),
        Property::COLUMNS => {
            let size = some(&longhands[..2], &values[..2]);
            is_initial(3).then(|| match is_initial(2) {
                true => size,
                false => format!("{size} / {}", values[2]),
            })
        }
        Property::MARKER => {
            let is_same = values.iter().all(|value| *value == values[0]);
            is_same.then(|| values[0].to_string())
        }
        Property::CORNER
        | Property::CORNER_TOP_LEFT
        | Property::CORNER_TOP_RIGHT
        | Property::CORNER_BOTTOM_RIGHT
        | Property::CORNER_BOTTOM_LEFT
        | Property::CORNER_START_START
        | Property::CORNER_START_END
        | Property::CORNER_END_START
        | Property::CORNER_END_END
        | Property::CORNER_TOP
        | Property::CORNER_BOTTOM
        | Property::CORNER_LEFT
        | Property::CORNER_RIGHT
        | Property::CORNER_BLOCK_START
        | Property::CORNER_BLOCK_END
        | Property::CORNER_INLINE_START
        | Property::CORNER_INLINE_END => Some(contract_corners(&values)),
        Property::BORDER_TOP_RADIUS
        | Property::BORDER_RIGHT_RADIUS
        | Property::BORDER_BOTTOM_RADIUS
        | Property::BORDER_LEFT_RADIUS
        | Property::BORDER_BLOCK_START_RADIUS
        | Property::BORDER_BLOCK_END_RADIUS
        | Property::BORDER_INLINE_START_RADIUS
        | Property::BORDER_INLINE_END_RADIUS => Some(radii_text(&values)),
        Property::PAGE_BREAK_AFTER | Property::PAGE_BREAK_BEFORE | Property::PAGE_BREAK_INSIDE => {
            match values[0].word()? {
                Word::PAGE => Some("always".to_owned()),
                Word::AUTO | Word::AVOID | Word::LEFT | Word::RIGHT => Some(values[0].to_string()),
                _ => None,
            }
        }
        Property::LINE_CLAMP => clamp_text(&values),
        Property::WEBKIT_LINE_CLAMP => {
            let [lines, ellipsis, continuing] = &values[..] else {
                return None;
            };
            if lines.is(Word::AUTO) && ellipsis.is(Word::NO_ELLIPSIS) && continuing.is(Word::NORMAL)
            {
                Some("none".to_owned())
            } else if lines.number().is_some()
                && ellipsis.is(Word::ELLIPSIS)
                && continuing.is(Word::WEBKIT_LEGACY)
            {
                Some(lines.to_string())
            } else {
                None
            }
        }
        Property::POSITION_TRY => Some(if is_initial(0) {
            values[1].to_string()
        } else {
            format!("{} {}", values[0], values[1])
        }),
        Property::OFFSET => {
            let mut parts = Vec::new();
            for at in 0..4 {
                if !is_initial(at) || at == 1 && !(is_initial(2) && is_initial(3)) {
                    parts.push(values[at].to_string());
                }
            }
            if parts.is_empty() {
                parts.push(values[0].to_string());
            }
            if !is_initial(4) {
                parts.push(format!("/ {}", values[4]));
            }
            Some(parts.join(" "))
        }
        Property::GRID_ROW | Property::GRID_COLUMN | Property::GRID_AREA => {
            let mut items = values;
            let implied = |start: &Value| {
                if matches!(start, Value::Name(_)) {
                    start.clone()
                } else {
                    Word::AUTO.into()
                }
            };
            if items.len() == 4 && items[3] == implied(&items[1]) {
                items.pop();
            }
            if items.len() == 3 && items[2] == implied(&items[0]) {
                items.pop();
            }
            if items.len() == 2 && items[1] == implied(&items[0]) {
                items.pop();
            }
            Some(
                items
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(" / "),
            )
        }
        Property::GRID_TEMPLATE => contract_grid_template(&values),
        Property::GRID => {
            if (3..6).all(is_initial) {
                return contract_grid_template(&values[..3]);
            }
            if !is_initial(2) {
                return None;
            }
            let is_dense = values[5].items().iter().any(|item| item.is(Word::DENSE));
            let flow = if is_dense {
                "auto-flow dense"
            } else {
                "auto-flow"
            };
            let is_column = values[5].items()[0].is(Word::COLUMN);
            if is_column && is_initial(1) && is_initial(3) {
                let mut text = format!("{} / {flow}", values[0]);
                if !is_initial(4) {
                    text.push_str(&format!(" {}", values[4]));
                }
                return Some(text);
            }
            if !is_column && is_initial(0) && is_initial(4) {
                let mut text = flow.to_owned();
                if !is_initial(3) {
                    text.push_str(&format!(" {}", values[3]));
                }
                text.push_str(&format!(" / {}", values[1]));
                return Some(text);
            }
            None
        }
        _ => None,
    }
}

/// Writes `background`.
fn contract_background(values: &[Value]) -> Option<String> {
    let longhands = Property::BACKGROUND.definition().longhands;
    let rows = rows(&values[..8])?;
    let last = rows.len() - 1;
    let mut layers = Vec::new();
    for (number, row) in rows.iter().enumerate() {
        let is_initial = |at: usize| row[at] == longhands[at].initial();
        let mut parts = Vec::new();
        if !is_initial(0) {
            parts.push(row[0].to_string());
        }
        let has_size = !is_initial(3);
        if !is_initial(1) || !is_initial(2) || has_size {
            parts.push(format!("{} {}", row[1], row[2]));
        }
        if has_size {
            parts.push(format!("/ {}", row[3]));
        }
        for at in [4, 5] {
            if !is_initial(at) {
                parts.push(row[at].to_string());
            }
        }
        if row[6] == row[7] {
            parts.push(row[6].to_string());
        } else if !is_initial(6) || !is_initial(7) {
            if !is_initial(6) || row[7].is(Word::PADDING_BOX) || row[7].is(Word::CONTENT_BOX) {
                parts.push(row[6].to_string());
            }
            if !is_initial(7) || !is_initial(6) {
                parts.push(row[7].to_string());
            }
        }
        if number == last && values[8] != longhands[8].initial() {
            parts.push(values[8].to_string());
        }
        if parts.is_empty() {
            parts.push("none".to_owned());
        }
        layers.push(parts.join(" "));
    }
    Some(layers.join(", "))
}

/// Writes `mask`.
fn contract_mask(longhands: &[Property], values: &[Value]) -> Option<String> {
    let rows = rows(values)?;
    let layer = |row: &Vec<Value>| {
        let is_initial = |at: usize| row[at] == longhands[at].initial();
        let mut parts = Vec::new();
        if !is_initial(0) {
            parts.push(row[0].to_string());
        }
        if !is_initial(1) || !is_initial(2) {
            parts.push(row[1].to_string());
        }
        if !is_initial(2) {
            parts.push(format!("/ {}", row[2]));
        }
        if !is_initial(3) {
            parts.push(row[3].to_string());
        }
        if !is_initial(4) || !is_initial(5) {
            parts.push(row[4].to_string());
        }
        if row[5] != row[4] {
            parts.push(row[5].to_string());
        }
        for at in [6, 7] {
            if !is_initial(at) {
                parts.push(row[at].to_string());
            }
        }
        if parts.is_empty() {
            "none".to_owned()
        } else {
            parts.join(" ")
        }
    };
    Some(rows.iter().map(layer).collect::<Vec<_>>().join(", "))
}

/// Writes `font`.
fn contract_font(longhands: &[Property], values: &[Value]) -> Option<String> {
    let mut parts = Vec::new();
    let mut size = String::new();
    for (property, value) in longhands.iter().zip(values) {
        let is_initial = *value == property.initial();
        match *property {
            Property::FONT_STYLE | Property::FONT_WEIGHT => {
                let is_usual = *property == Property::FONT_WEIGHT && *value == Value::Number(400.0);
                if !is_initial && !is_usual {
                    parts.push(value.to_string());
                }
            }
            Property::FONT_VARIANT_CAPS => match value.word()? {
                Word::NORMAL => {}
                Word::SMALL_CAPS => parts.push(value.to_string()),
                _ => return None,
            },
            Property::FONT_WIDTH => {
                let name = width_name(value)?;
                if !is_initial && name != "normal" {
                    parts.push(name.to_owned());
                }
            }
            Property::FONT_SIZE => size = value.to_string(),
            Property::LINE_HEIGHT => {
                if !is_initial {
                    size.push_str(&format!(" / {value}"));
                }
            }
            Property::FONT_FAMILY => {
                parts.push(std::mem::take(&mut size));
                parts.push(value.to_string());
            }
            _ if !is_initial => return None,
            _ => {}
        }
    }
    Some(parts.join(" "))
}

/// Returns the keyword for a width of letters.
pub fn width_name(value: &Value) -> Option<&'static str> {
    if let Some(word) = value.word() {
        return Some(word.name());
    }
    let Value::Percent(number) = value else {
        return None;
    };
    let names = [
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
    let found = names.iter().find(|(known, _)| known == number);
    found.map(|(_, name)| *name)
}

/// Writes `grid-template`.
fn contract_grid_template(values: &[Value]) -> Option<String> {
    let [rows, columns, areas] = values else {
        return None;
    };
    if areas.is(Word::NONE) {
        if rows.is(Word::NONE) && columns.is(Word::NONE) {
            return Some("none".to_owned());
        }
        return Some(format!("{rows} / {columns}"));
    }
    let texts = areas.items();
    let mut parts: Vec<String> = Vec::new();
    let mut names = Vec::new();
    let mut is_open = false;
    let mut count = 0;
    let mut is_after = false;
    for item in rows.items() {
        match item {
            Value::Mark('[') => {
                is_open = true;
                names = vec![item.clone()];
            }
            Value::Mark(']') => {
                is_open = false;
                names.push(item.clone());
                parts.push(Value::list(std::mem::take(&mut names)).to_string());
                is_after = true;
            }
            _ if is_open => names.push(item.clone()),
            Value::Function(function) if function.name == Word::REPEAT => return None,
            Value::Word(Word::NONE | Word::SUBGRID) => return None,
            _ => {
                parts.push(texts.get(count)?.to_string());
                count += 1;
                if !item.is(Word::AUTO) {
                    parts.push(item.to_string());
                }
                is_after = false;
            }
        }
    }
    let _ = is_after;
    if count != texts.len() {
        return None;
    }
    if !columns.is(Word::NONE) {
        let has_repeat = |item: &Value| {
            item.as_function()
                .is_some_and(|function| function.name == Word::REPEAT)
                || item.is(Word::SUBGRID)
        };
        if columns.items().iter().any(has_repeat) {
            return None;
        }
        parts.push(format!("/ {columns}"));
    }
    Some(parts.join(" "))
}
