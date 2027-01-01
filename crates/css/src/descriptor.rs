//! What the descriptors of `@font-face` take and how they are written.

use crate::function::arguments;
use crate::parse::{parse_longhand, split};
use crate::property::Property;
use crate::token::Token;
use crate::value::Value;
use crate::word::Word;

/// The formats of fonts that `format()` names with a keyword.
const FORMATS: [&str; 7] = [
    "collection",
    "embedded-opentype",
    "opentype",
    "svg",
    "truetype",
    "woff",
    "woff2",
];

/// What `tech()` names.
const TECHNOLOGIES: [&str; 12] = [
    "features-opentype",
    "features-aat",
    "features-graphite",
    "color-colrv0",
    "color-colrv1",
    "color-svg",
    "color-sbix",
    "color-cbdt",
    "variations",
    "variations-avarv2",
    "palettes",
    "incremental",
];

/// Reports whether a text is one of some keywords in letters of any size.
fn is_one_of(text: &str, known: &[&str]) -> bool {
    known.iter().any(|name| text.eq_ignore_ascii_case(name))
}

/// Returns the value of a property unless it is one of any property or is only
/// known for an element.
fn plain(property: Property, text: &str) -> Option<Value> {
    let value = parse_longhand(property, text)?;
    let is_global = value.word().is_some_and(Word::is_global);
    (!is_global && !matches!(value, Value::Raw(_))).then_some(value)
}

/// Returns a percentage that is not negative as it was written.
fn share(text: &str) -> Option<String> {
    let value = plain(Property::WIDTH, text)?;
    matches!(value, Value::Percent(number) if number >= 0.0).then(|| value.to_string())
}

/// Returns one or two values of a property that bound a range.
fn pair(property: Property, text: &str) -> Option<String> {
    let read = |text: &str| {
        plain(property, text)
            .filter(|value| !matches!(value.word(), Some(Word::BOLDER | Word::LIGHTER)))
    };
    let pieces = split(text);
    let mut depth = 0;
    let mut gap = None;
    for piece in &pieces {
        match piece.token {
            Token::Function(_) | Token::ParenOpen => depth += 1,
            Token::ParenClose => depth -= 1,
            Token::Whitespace if depth == 0 => {
                gap = Some(piece.start);
                break;
            }
            _ => {}
        }
    }
    let Some(gap) = gap else {
        return read(text).map(|value| value.to_string());
    };
    let first = read(&text[..gap])?.to_string();
    let second = read(text[gap..].trim())?.to_string();
    Some(match first == second {
        true => first,
        false => format!("{first} {second}"),
    })
}

/// Returns the value of `font-style` in a rule, where `oblique` can bound a
/// range of angles.
fn style(text: &str) -> Option<String> {
    let is_usual = |written: String| {
        let angle = written.strip_prefix("oblique ");
        let size = angle.map(|angle| angle.trim_end_matches(char::is_alphabetic));
        match size == Some("0") {
            true => "normal".to_owned(),
            false => written,
        }
    };
    if let Some(value) = plain(Property::FONT_STYLE, text) {
        return Some(is_usual(value.to_string()));
    }
    let mut words = text.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("oblique") {
        return None;
    }
    let mut angle = || {
        let text = format!("oblique {}", words.next()?);
        let written = plain(Property::FONT_STYLE, &text)?.to_string();
        let written = written.strip_prefix("oblique ").unwrap_or("0deg");
        Some(written.to_owned())
    };
    let (first, second) = (angle()?, angle()?);
    if words.next().is_some() {
        return None;
    }
    Some(match first == second {
        true => is_usual(format!("oblique {first}")),
        false => format!("oblique {first} {second}"),
    })
}

/// Returns the ranges of characters of `unicode-range`, such as `U+4??, U+20-7F`.
fn ranges(text: &str) -> Option<String> {
    let mut plain = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("/*") {
        plain.push_str(before);
        rest = after.split_once("*/").map_or("", |(_, after)| after);
    }
    plain.push_str(rest);
    let number = |digits: &str| {
        let is_fine =
            (1..=6).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
        is_fine.then(|| u32::from_str_radix(digits, 16).ok())?
    };
    let mut out = Vec::new();
    for part in plain.split(',') {
        let part = part.trim();
        let rest = part
            .strip_prefix("U+")
            .or_else(|| part.strip_prefix("u+"))?;
        let (first, last) = match rest.split_once('-') {
            Some((first, last)) => (number(first)?, number(last)?),
            None => {
                if rest.trim_end_matches('?').contains('?') {
                    return None;
                }
                (
                    number(&rest.replace('?', "0"))?,
                    number(&rest.replace('?', "F"))?,
                )
            }
        };
        if first > last || last > 0x10_ffff {
            return None;
        }
        out.push(match first == last {
            true => format!("U+{first:X}"),
            false => format!("U+{first:X}-{last:X}"),
        });
    }
    Some(out.join(", "))
}

/// Returns the name of the function a text starts with, in small letters, what
/// is in it, and what follows it.
fn call(text: &str) -> Option<(String, &str, &str)> {
    let pieces = split(text);
    let Token::Function(name) = &pieces.first()?.token else {
        return None;
    };
    let mut depth = 0;
    for piece in &pieces {
        match piece.token {
            Token::Function(_) | Token::ParenOpen => depth += 1,
            Token::ParenClose => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            let open = text.find('(')? + 1;
            let inside = text[open..piece.start].trim();
            return Some((
                name.to_ascii_lowercase(),
                inside,
                text[piece.start + 1..].trim(),
            ));
        }
    }
    None
}

/// Returns the types in the text of a descriptor of `@view-transition`, or
/// nothing if it is wrong.
pub fn transition_types(text: &str) -> Option<Vec<String>> {
    let words = words(text);
    if let [Token::Ident(word)] = &words[..]
        && word.eq_ignore_ascii_case("none")
    {
        return Some(Vec::new());
    }
    let read = |token: &Token| match token {
        Token::Ident(name) => {
            let is_word = Word::find(name)
                .is_some_and(|word| word.is_global() || matches!(word, Word::NONE | Word::DEFAULT));
            (!is_word && !name.starts_with("-ua-")).then(|| name.to_string())
        }
        _ => None,
    };
    words.iter().map(read).collect()
}

/// Returns the types that a rule `@view-transition` with some descriptors gives
/// the view transitions between documents, or nothing if it wants none.
pub fn crossing(list: &[(Box<str>, Box<str>)]) -> Option<Vec<String>> {
    let find = |name: &str| {
        let found = list.iter().rfind(|(known, _)| **known == *name);
        found.map(|(_, value)| &**value)
    };
    if find("navigation") != Some("auto") {
        return None;
    }
    Some(find("types").and_then(transition_types).unwrap_or_default())
}

/// Returns the value of a descriptor of `@view-transition` as it is written,
/// unless it is wrong.
pub fn view_transition(name: &str, value: &str) -> Option<String> {
    match name {
        "navigation" => match &words(value)[..] {
            [Token::Ident(word)] => {
                let word = word.to_ascii_lowercase();
                matches!(word.as_str(), "auto" | "none").then_some(word)
            }
            _ => None,
        },
        "types" => {
            let types = transition_types(value)?;
            if types.is_empty() {
                return Some("none".to_owned());
            }
            let mut out = String::new();
            for (at, kind) in types.iter().enumerate() {
                if at > 0 {
                    out.push(' ');
                }
                crate::value::write_name(&mut out, kind);
            }
            Some(out)
        }
        _ => None,
    }
}

/// Returns the tokens of a text without the spaces.
fn words(text: &str) -> Vec<Token<'_>> {
    split(text)
        .into_iter()
        .map(|piece| piece.token)
        .filter(|token| *token != Token::Whitespace)
        .collect()
}

/// Reports whether what `local()` holds is the name of a font.
fn is_local_name(text: &str) -> bool {
    match &words(text)[..] {
        [Token::String(_)] => true,
        [Token::Ident(name)] => {
            Word::find(name).is_none_or(|word| !word.is_global() && word != Word::DEFAULT)
        }
        several => {
            !several.is_empty() && several.iter().all(|token| matches!(token, Token::Ident(_)))
        }
    }
}

/// Reports whether what `url()` holds is a string followed by modifiers of
/// the request, each at most once.
fn is_address_call(inside: &str) -> bool {
    let pieces = split(inside);
    let Some(Token::String(_)) = pieces.first().map(|piece| &piece.token) else {
        return false;
    };
    let start = pieces.get(1).map_or(inside.len(), |piece| piece.start);
    let mut rest = inside[start..].trim();
    let mut seen = Vec::new();
    while !rest.is_empty() {
        let Some((name, _, after)) = call(rest) else {
            return false;
        };
        let is_known = matches!(
            name.as_str(),
            "cross-origin" | "referrer-policy" | "integrity"
        );
        if !is_known || seen.contains(&name) {
            return false;
        }
        seen.push(name);
        rest = after;
    }
    true
}

/// Reports whether a part of `src` says where a font is and nothing that is not
/// known.
fn is_source(text: &str) -> bool {
    let text = text.trim();
    let after_address = match words(text).first() {
        Some(Token::Url(_)) => {
            let end = split(text).get(1).map_or(text.len(), |piece| piece.start);
            text[end..].trim()
        }
        _ => match call(text) {
            Some((name, inside, rest)) if name == "local" => {
                return rest.is_empty() && is_local_name(inside);
            }
            Some((name, inside, rest)) if name == "url" && is_address_call(inside) => rest,
            _ => return false,
        },
    };
    let mut rest = after_address;
    if let Some((name, inside, after)) = call(rest)
        && name == "format"
    {
        let is_known = match &words(inside)[..] {
            [Token::String(_)] => true,
            [Token::Ident(format)] => is_one_of(format, &FORMATS),
            _ => false,
        };
        if !is_known {
            return false;
        }
        rest = after;
    }
    if let Some((name, inside, after)) = call(rest)
        && name == "tech"
    {
        let is_known = arguments(inside).iter().all(
            |part| matches!(&words(part)[..], [Token::Ident(own)] if is_one_of(own, &TECHNOLOGIES)),
        );
        if !is_known {
            return false;
        }
        rest = after;
    }
    rest.is_empty()
}

/// Splits a text at the characters that are outside brackets and quotes.
fn split_outside(text: &str, at: impl Fn(char) -> bool) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote = None;
    let mut start = 0;
    for (index, letter) in text.char_indices() {
        match (quote, letter) {
            (Some(open), _) if letter == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(letter),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, _) if depth == 0 && at(letter) => {
                parts.push(&text[start..index]);
                start = index + letter.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Returns the families of `font-family` in `@font-palette-values`, which can
/// not be generic.
fn palette_families(text: &str) -> Option<String> {
    let value = plain(Property::FONT_FAMILY, text)?;
    let has_generic = value
        .layers()
        .any(|layer| matches!(layer, [Value::Word(_)]));
    (!has_generic).then(|| value.to_string())
}

/// Splits a pair of `override-colors` at the first space that is in no
/// parentheses.
pub fn split_index(pair: &str) -> Option<(&str, &str)> {
    let mut depth = 0_u32;
    let at = pair.find(|c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0 && c.is_whitespace()
    })?;
    Some((&pair[..at], &pair[at..]))
}

/// Returns the pairs of a color and the number of its place that
/// `override-colors` takes.
fn palette_colors(text: &str) -> Option<String> {
    let mut pairs = Vec::new();
    for pair in split_outside(text, |letter| letter == ',') {
        let pair = pair.trim();
        let (index, color) = split_index(pair)?;
        let is_calc = index.to_ascii_lowercase().starts_with("calc(");
        if !is_calc && (index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit())) {
            return None;
        }
        let color = color.trim();
        let lower = color.to_ascii_lowercase();
        let is_unfixed = ["canvas", "currentcolor", "light-dark", "sibling-index"]
            .iter()
            .any(|name| lower.contains(name));
        if color.is_empty() || is_unfixed {
            return None;
        }
        let value = parse_longhand(Property::COLOR, color)?;
        if value.word().is_some_and(Word::is_global) || matches!(value, Value::Raw(_)) {
            return None;
        }
        pairs.push(format!("{index} {value}"));
    }
    Some(pairs.join(", "))
}

/// Returns how a descriptor of `@font-palette-values` is kept, or nothing if its
/// name is unknown or its value is not valid.
pub fn palette(name: &str, value: &str) -> Option<String> {
    match name {
        "font-family" => palette_families(value),
        "base-palette" => {
            let lower = value.trim().to_ascii_lowercase();
            let is_fine = matches!(lower.as_str(), "light" | "dark")
                || !lower.is_empty() && lower.bytes().all(|byte| byte.is_ascii_digit());
            is_fine.then_some(lower)
        }
        "override-colors" => palette_colors(value),
        _ => None,
    }
}

/// Returns how a descriptor of `@font-face` is kept, or nothing if its value is
/// not valid. Values of names that are not listed here are kept as written.
pub fn font_face(name: &str, value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let or_auto = |found: Option<String>| match lower.as_str() {
        "auto" => Some(lower.clone()),
        _ => found,
    };
    let is_checked = matches!(
        name,
        "font-style"
            | "font-weight"
            | "font-width"
            | "font-stretch"
            | "unicode-range"
            | "font-feature-settings"
            | "font-variation-settings"
            | "font-display"
            | "ascent-override"
            | "descent-override"
            | "line-gap-override"
            | "size-adjust"
            | "src"
    );
    if is_checked && lower.ends_with("important") {
        return None;
    }
    match name {
        "font-style" => or_auto(style(value)),
        "font-weight" => or_auto(pair(Property::FONT_WEIGHT, value)),
        "font-width" | "font-stretch" => or_auto(pair(Property::FONT_WIDTH, value)),
        "unicode-range" => ranges(value),
        "font-feature-settings" => {
            plain(Property::FONT_FEATURE_SETTINGS, value).map(|value| value.to_string())
        }
        "font-variation-settings" => {
            plain(Property::FONT_VARIATION_SETTINGS, value).map(|value| value.to_string())
        }
        "font-display" => {
            is_one_of(value, &["auto", "block", "swap", "fallback", "optional"]).then_some(lower)
        }
        "size-adjust" => share(value),
        "ascent-override" | "descent-override" | "line-gap-override" => match lower.as_str() {
            "normal" => Some(lower),
            _ => share(value),
        },
        "src" => {
            let parts: Vec<String> = arguments(value)
                .into_iter()
                .map(str::trim)
                .filter(|part| is_source(part))
                .map(|part| match part.find(" tech(") {
                    Some(at) => format!("{}{}", &part[..at], part[at..].to_ascii_lowercase()),
                    None => part.to_owned(),
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        _ => Some(value.to_owned()),
    }
}
