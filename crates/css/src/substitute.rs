//! Putting values in place of `var()` and the functions like it.

use crate::calc;
use crate::container::ContainerQuery;
use crate::function::{Function, if_holds, is_dashed_name};
use crate::media::MediaList;
use crate::parse::split;
use crate::raw::{Part, Raw};
use crate::token::Token;
use crate::value::{Unit, write_text};
use crate::word::Word;
use dom::Atom;
use std::rc::Rc;

/// Knows what the functions stand for.
pub trait Values {
    /// Returns the value of a property of the page.
    fn custom(&mut self, name: Atom) -> Option<Rc<str>>;

    /// Returns the value of an attribute.
    fn attribute(&mut self, name: &str) -> Option<String>;

    /// Returns how many siblings there are, or which of them this is.
    fn siblings(&mut self, _is_count: bool) -> usize {
        2
    }

    /// Returns the value `inherit()` takes a custom property from.
    fn inherited(&mut self, _name: Atom) -> Option<Rc<str>> {
        None
    }

    /// Returns what a custom property has initially.
    fn initial(&mut self, _name: Atom) -> Option<Rc<str>> {
        None
    }

    /// Returns what a custom property is compared with where `style()` names
    /// a value: nothing inside if that is no value at all, and nothing if the
    /// value is not valid.
    fn meaning(&mut self, _name: Atom, value: &str) -> Option<Option<Rc<str>>> {
        Some(Some(value.into()))
    }

    /// Reports whether a test of `if()` other than `style()` holds, given
    /// its name in small letters and what is in its parentheses.
    fn test(&mut self, _name: &str, _inside: &str) -> bool {
        false
    }

    /// Returns what a value measures and how much, to compare it.
    fn amount(&mut self, _text: &str) -> Option<(u8, f64)> {
        None
    }

    /// Returns the function of the page with a name.
    fn function(&mut self, _name: Atom) -> Option<Rc<Function>> {
        None
    }

    /// Reports whether a call of a function is part of a call of the same
    /// one, and marks all calls in between as circular.
    fn enter_circle(&mut self, _name: Atom) -> bool {
        false
    }

    /// Returns a value as a syntax computes it, or nothing if it does not
    /// fit.
    fn computed(&mut self, syntax: &str, text: &str) -> Option<String> {
        crate::register::matches(syntax, text).then(|| text.to_owned())
    }

    /// Reports whether media queries hold.
    fn fits_media(&mut self, _media: &MediaList) -> bool {
        false
    }

    /// Reports whether one of the queries about containers holds.
    fn fits_containers(&mut self, _queries: &[ContainerQuery]) -> bool {
        false
    }
}

/// Knows nothing but that there are two siblings.
pub struct Counts;

impl Values for Counts {
    fn custom(&mut self, _name: Atom) -> Option<Rc<str>> {
        None
    }

    fn attribute(&mut self, _name: &str) -> Option<String> {
        None
    }
}

/// The longest text that is made.
const MOST_LENGTH: usize = 1 << 20;

/// Returns a text with values in place of functions, or nothing if one of
/// them has none.
pub fn substitute(text: &str, values: &mut dyn Values) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    write(text, values, &mut out, 0)?;
    Some(out)
}

/// Returns a source with values in place of functions, or nothing if one of them
/// has none.
pub fn fill(raw: &Raw, values: &mut dyn Values) -> Option<String> {
    let text = raw.text.as_str();
    let Some(parts) = raw.parts() else {
        return substitute(text, values);
    };
    let mut out = String::with_capacity(text.len());
    let mut has_value = false;
    for part in parts {
        match part {
            Part::Text(range) => {
                let text = &text[range.clone()];
                if has_value && text.starts_with(|c| is_joined(c) || c == '(') {
                    keep_apart(&mut out);
                }
                out.push_str(text);
            }
            Part::Custom(name, other) => {
                keep_apart(&mut out);
                match (values.custom(*name), other) {
                    (Some(value), _) => out.push_str(&value),
                    (None, Some(other)) => {
                        write(unbraced(&text[other.clone()]), values, &mut out, 1)?;
                    }
                    (None, None) => return None,
                }
                if out.len() >= MOST_LENGTH {
                    return None;
                }
                has_value = true;
            }
        }
    }
    Some(out)
}

/// Reports whether a character would become one token with others beside it.
fn is_joined(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '%')
}

/// Keeps what is written next from becoming one token with what is there.
fn keep_apart(out: &mut String) {
    if out.ends_with(is_joined) {
        out.push_str("/**/");
    }
}

/// Returns the index of the item that `random-item()` takes. A `fixed` key
/// says where in the list it is; other keys pick by a hash of their text.
fn chosen(key: &str, count: usize) -> usize {
    let fixed = key
        .split_whitespace()
        .skip_while(|word| !word.eq_ignore_ascii_case("fixed"))
        .nth(1)
        .and_then(|number| number.parse::<f64>().ok());
    let place = fixed.unwrap_or_else(|| {
        let hash = key.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
        f64::from(hash) / (f64::from(u32::MAX) + 1.0)
    });
    ((place.clamp(0.0, 1.0) * count as f64) as usize).min(count.saturating_sub(1))
}

/// Splits the arguments of a function at the first mark outside of brackets.
fn split_first<'a>(text: &'a str, mark: &Token) -> (&'a str, Option<&'a str>) {
    let mut depth = 0;
    for piece in split(text) {
        match &piece.token {
            Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen => {
                depth += 1;
            }
            Token::ParenClose | Token::SquareClose | Token::CurlyClose => depth -= 1,
            token if depth == 0 && token == mark => {
                return (&text[..piece.start], Some(&text[piece.start + 1..]));
            }
            _ => {}
        }
    }
    (text, None)
}

/// Returns the safe areas and other values of `env()`.
fn environment(name: &str) -> Option<&'static str> {
    let known = [
        "safe-area-inset-top",
        "safe-area-inset-right",
        "safe-area-inset-bottom",
        "safe-area-inset-left",
        "safe-area-max-inset-bottom",
        "keyboard-inset-top",
        "keyboard-inset-right",
        "keyboard-inset-bottom",
        "keyboard-inset-left",
        "keyboard-inset-width",
        "keyboard-inset-height",
        "titlebar-area-x",
        "titlebar-area-y",
    ];
    known.contains(&name).then_some("0px")
}

/// Reports whether a name is that of a function that is replaced.
pub(crate) fn is_replaced(name: &str) -> bool {
    crate::parse::is_sibling_function(name)
        || is_dashed_name(name)
        || ["var", "env", "attr", "if", "inherit", "random-item"]
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
}

/// Writes a text with values in place of functions.
fn write(text: &str, values: &mut dyn Values, out: &mut String, depth: usize) -> Option<()> {
    if depth > 64 || out.len() > MOST_LENGTH {
        return None;
    }
    if !text.contains('(') {
        out.push_str(text);
        return Some(());
    }
    let pieces = split(text);
    let mut from = 0;
    let mut at = 0;
    while at < pieces.len() {
        let start = pieces[at].start;
        let Token::Function(name) = &pieces[at].token else {
            at += 1;
            continue;
        };
        if !is_replaced(name) {
            at += 1;
            continue;
        }
        out.push_str(&text[from..start]);
        let inside = start + name_length(&text[start..]);
        let mut level = 1;
        at += 1;
        while at < pieces.len() {
            match pieces[at].token {
                Token::Function(_) | Token::ParenOpen => level += 1,
                Token::ParenClose => level -= 1,
                _ => {}
            }
            if level == 0 {
                break;
            }
            at += 1;
        }
        let end = pieces.get(at).map_or(text.len(), |piece| piece.start);
        at += 1;
        from = pieces.get(at).map_or(text.len(), |piece| piece.start);
        keep_apart(out);
        replace(name, &text[inside..end], values, out, depth)?;
        let next = text[from..].chars().next();
        if next.is_some_and(|c| is_joined(c) || c == '(') {
            keep_apart(out);
        }
    }
    out.push_str(&text[from..]);
    Some(())
}

/// Returns the length of a name with its parenthesis.
fn name_length(text: &str) -> usize {
    text.find('(').map_or(text.len(), |at| at + 1)
}

/// Returns an argument without the curly brackets around the whole of it.
fn unbraced(argument: &str) -> &str {
    let argument = argument.trim();
    argument
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(argument)
        .trim()
}

/// Writes what a function stands for.
fn replace(
    name: &str,
    inside: &str,
    values: &mut dyn Values,
    out: &mut String,
    depth: usize,
) -> Option<()> {
    if crate::parse::is_sibling_function(name) {
        let is_count = name.eq_ignore_ascii_case("sibling-count");
        out.push_str(&values.siblings(is_count).to_string());
        return Some(());
    }
    if name.eq_ignore_ascii_case("if") {
        let mut rest = Some(inside);
        while let Some(text) = rest {
            let (branch, after) = split_first(text, &Token::Semicolon);
            rest = after;
            let (condition, value) = split_first(branch, &Token::Colon);
            let Some(value) = value else { continue };
            let condition = condition.trim();
            if condition.eq_ignore_ascii_case("else") || if_holds(values, condition) {
                return write(value.trim_start(), values, out, depth + 1);
            }
        }
        return None;
    }
    if is_dashed_name(name) {
        let mut given = Vec::new();
        if !inside.trim().is_empty() {
            for argument in crate::function::arguments(inside) {
                let argument = argument.trim();
                if argument.is_empty() {
                    return None;
                }
                let argument = argument
                    .strip_prefix('{')
                    .and_then(|rest| rest.strip_suffix('}'))
                    .unwrap_or(argument);
                let mut made = String::new();
                let is_made = write(argument.trim(), values, &mut made, depth + 1);
                given.push(is_made.map(|()| made.trim().to_owned()));
            }
        }
        let made = crate::function::call(values, Atom::new(name), given)?;
        out.push_str(&made);
        return (out.len() < MOST_LENGTH).then_some(());
    }
    if name.eq_ignore_ascii_case("random-item") {
        let mut parts = crate::function::arguments(inside).into_iter();
        let key = parts.next()?.trim();
        let items: Vec<&str> = parts.map(str::trim).collect();
        let item = items.get(chosen(key, items.len()))?;
        let item = item
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .unwrap_or(item);
        return write(item.trim(), values, out, depth + 1);
    }
    if name.eq_ignore_ascii_case("inherit") {
        let (first, fallback) = split_first(inside, &Token::Comma);
        return match values.inherited(Atom::new(first.trim())) {
            Some(value) => {
                out.push_str(value.trim());
                (out.len() < MOST_LENGTH).then_some(())
            }
            None => {
                let fallback = fallback?.trim();
                let fallback = fallback
                    .strip_prefix('{')
                    .and_then(|rest| rest.strip_suffix('}'))
                    .unwrap_or(fallback);
                write(fallback.trim(), values, out, depth + 1)
            }
        };
    }
    let (first, fallback) = split_first(inside, &Token::Comma);
    let first = if name.eq_ignore_ascii_case("var") {
        unbraced(first)
    } else {
        first
    };
    let mut named = String::new();
    let is_made = name.eq_ignore_ascii_case("var")
        && split(first)
            .into_iter()
            .any(|piece| matches!(&piece.token, Token::Function(inner) if is_replaced(inner)));
    let first = if is_made {
        match write(first, values, &mut named, depth + 1) {
            Some(()) => named.as_str(),
            None => "",
        }
    } else {
        first
    };
    let mut words = split(first)
        .into_iter()
        .filter(|piece| piece.token != Token::Whitespace);
    let own = match words.next().map(|piece| piece.token) {
        Some(Token::Ident(own)) if !is_made || own.starts_with("--") && words.next().is_none() => {
            own
        }
        _ if name.eq_ignore_ascii_case("var") => {
            return write(unbraced(fallback?), values, out, depth + 1);
        }
        _ => return None,
    };
    let mut words = split(first)
        .into_iter()
        .filter(|piece| piece.token != Token::Whitespace)
        .skip(1);
    let found;
    if name.eq_ignore_ascii_case("var") {
        found = values
            .custom(Atom::new(&own))
            .map(|value| value.to_string());
    } else if name.eq_ignore_ascii_case("env") {
        found = environment(&own).map(str::to_owned);
    } else {
        let kind = words.next();
        let kind_start = kind.as_ref().map_or(first.len(), |piece| piece.start);
        let attribute = values.attribute(&own);
        found = match (attribute, kind.map(|piece| piece.token)) {
            (None, None) if fallback.is_none() => Some("\"\"".to_owned()),
            (None, _) => None,
            (Some(value), None) => {
                let mut text = String::new();
                write_text(&mut text, &value);
                Some(text)
            }
            (Some(value), Some(Token::Ident(kind))) => typed(&value, &kind),
            (Some(value), Some(Token::Delim('%'))) => typed(&value, "%"),
            (Some(value), Some(Token::Function(_))) => {
                let syntax = first[kind_start..].trim();
                let syntax = syntax.trim_start_matches("type(").trim_end_matches(')');
                let mut inner = String::new();
                write(&value, values, &mut inner, depth + 1)?;
                crate::register::matches(syntax.trim(), &inner).then_some(inner)
            }
            _ => None,
        };
    }
    match (found, fallback) {
        (Some(value), _) => {
            out.push_str(&value);
            (out.len() < MOST_LENGTH).then_some(())
        }
        (None, Some(fallback)) => write(unbraced(fallback), values, out, depth + 1),
        (None, None) => None,
    }
}

/// Returns the value of an attribute with a unit or as a kind of value.
fn typed(value: &str, kind: &str) -> Option<String> {
    let value = value.trim();
    if kind.eq_ignore_ascii_case("raw-string") || kind.eq_ignore_ascii_case("string") {
        let mut text = String::new();
        write_text(&mut text, value);
        return Some(text);
    }
    let pieces = split(value);
    let is_number = matches!(&pieces[..], [only] if matches!(only.token, Token::Number(..)));
    if kind.eq_ignore_ascii_case("number") {
        let is_math = pieces
            .first()
            .and_then(|piece| piece.word)
            .is_some_and(|word: Word| calc::is_math(word));
        return (is_number || is_math).then(|| value.to_owned());
    }
    if kind == "%" || Unit::find(kind).is_some() {
        return is_number.then(|| format!("{value}{kind}"));
    }
    None
}
