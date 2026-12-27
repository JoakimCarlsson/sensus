//! Putting values in place of `var()` and the functions like it.

use crate::calc;
use crate::parse::split;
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

    /// Reports whether the condition of `if()` holds.
    fn holds(&mut self, _condition: &str) -> bool {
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
fn is_replaced(name: &str) -> bool {
    crate::parse::is_sibling_function(name)
        || ["var", "env", "attr", "if"]
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
}

/// Writes a text with values in place of functions.
fn write(text: &str, values: &mut dyn Values, out: &mut String, depth: usize) -> Option<()> {
    if depth > 64 || out.len() > MOST_LENGTH {
        return None;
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
        let is_apart = |out: &mut String| {
            if out.ends_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_' || c == '%') {
                out.push_str("/**/");
            }
        };
        is_apart(out);
        replace(name, &text[inside..end], values, out, depth)?;
        let next = text[from..].chars().next();
        if next.is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '(' || c == '%')
        {
            is_apart(out);
        }
    }
    out.push_str(&text[from..]);
    Some(())
}

/// Returns the length of a name with its parenthesis.
fn name_length(text: &str) -> usize {
    text.find('(').map_or(text.len(), |at| at + 1)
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
            if condition.eq_ignore_ascii_case("else") || values.holds(condition) {
                return write(value.trim(), values, out, depth + 1);
            }
        }
        return None;
    }
    let (first, fallback) = split_first(inside, &Token::Comma);
    let mut words = split(first)
        .into_iter()
        .filter(|piece| piece.token != Token::Whitespace);
    let Some(Token::Ident(own)) = words.next().map(|piece| piece.token) else {
        return None;
    };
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
        (None, Some(fallback)) => write(fallback.trim(), values, out, depth + 1),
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
