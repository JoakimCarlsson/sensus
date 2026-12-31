//! Conditions of rules: `and`, `or` and `not` between tests, and those that ask
//! what values and selectors are supported.

use crate::parse::{self, Input, split};
use crate::property::Property;
use crate::selector::{Namespaces, SelectorList};
use crate::token::Token;
use std::fmt::{self, Display, Formatter};

/// Tests joined by words.
#[derive(Clone, PartialEq, Debug)]
pub enum Condition<T> {
    /// A single test.
    Test(T),
    /// The opposite.
    Not(Box<Condition<T>>),
    /// All of them.
    And(Vec<Condition<T>>),
    /// Any of them.
    Or(Vec<Condition<T>>),
    /// One in parentheses.
    Group(Box<Condition<T>>),
    /// Something that is not known.
    Unknown(String),
}

impl<T: Display> Display for Condition<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut join = |list: &[Condition<T>], word: &str| {
            for (at, part) in list.iter().enumerate() {
                if at > 0 {
                    write!(f, " {word} ")?;
                }
                write!(f, "{part}")?;
            }
            Ok(())
        };
        match self {
            Condition::Test(test) => write!(f, "{test}"),
            Condition::Not(inner) => write!(f, "not {inner}"),
            Condition::And(list) => join(list, "and"),
            Condition::Or(list) => join(list, "or"),
            Condition::Group(inner) => write!(f, "({inner})"),
            Condition::Unknown(text) => f.write_str(text),
        }
    }
}

impl<T> Condition<T> {
    /// Reports whether all of it is known, given what that is for tests.
    pub fn is_known(&self, test: &dyn Fn(&T) -> bool) -> bool {
        match self {
            Condition::Test(inner) => test(inner),
            Condition::Not(inner) | Condition::Group(inner) => inner.is_known(test),
            Condition::And(list) | Condition::Or(list) => {
                list.iter().all(|part| part.is_known(test))
            }
            Condition::Unknown(_) => false,
        }
    }

    /// Works out whether it holds, where nothing is known about some tests.
    pub fn holds(&self, test: &dyn Fn(&T) -> Option<bool>) -> Option<bool> {
        match self {
            Condition::Test(inner) => test(inner),
            Condition::Not(inner) => inner.holds(test).map(|holds| !holds),
            Condition::Group(inner) => inner.holds(test),
            Condition::And(list) => {
                let mut result = Some(true);
                for part in list {
                    match part.holds(test) {
                        Some(false) => return Some(false),
                        None => result = None,
                        Some(true) => {}
                    }
                }
                result
            }
            Condition::Or(list) => {
                let mut result = Some(false);
                for part in list {
                    match part.holds(test) {
                        Some(true) => return Some(true),
                        None => result = None,
                        Some(false) => {}
                    }
                }
                result
            }
            Condition::Unknown(_) => None,
        }
    }
}

/// Reads a single test, up to but not beyond its last token. It is given the
/// tokens at the opening parenthesis or function.
pub type ReadTest<'a, T> = dyn Fn(&mut Input) -> Option<T> + 'a;

/// How deep conditions can be.
const MOST_DEPTH: usize = 64;

/// Takes a word.
fn eat(input: &mut Input, word: &str) -> bool {
    let mark = input.mark();
    input.skip_space();
    if matches!(input.next(), Some(Token::Ident(name)) if name.eq_ignore_ascii_case(word)) {
        return true;
    }
    input.back(mark);
    false
}

/// Reads a condition. `or` is only allowed if `has_or` is set.
pub fn read<T>(input: &mut Input, has_or: bool, test: &ReadTest<'_, T>) -> Option<Condition<T>> {
    read_deep(input, has_or, test, 0)
}

/// Reads a condition inside others.
fn read_deep<T>(
    input: &mut Input,
    has_or: bool,
    test: &ReadTest<'_, T>,
    depth: usize,
) -> Option<Condition<T>> {
    if depth > MOST_DEPTH {
        return None;
    }
    if eat(input, "not") {
        return Some(Condition::Not(Box::new(read_part(input, test, depth)?)));
    }
    let first = read_part(input, test, depth)?;
    for word in ["and", "or"] {
        if !eat(input, word) {
            continue;
        }
        if word == "or" && !has_or {
            return None;
        }
        let mut list = vec![first, read_part(input, test, depth)?];
        while eat(input, word) {
            list.push(read_part(input, test, depth)?);
        }
        let make = if word == "and" {
            Condition::And
        } else {
            Condition::Or
        };
        return Some(make(list));
    }
    Some(first)
}

/// Reads a test or a condition in parentheses.
fn read_part<T>(input: &mut Input, test: &ReadTest<'_, T>, depth: usize) -> Option<Condition<T>> {
    input.skip_space();
    let mark = input.mark();
    let start = input.offset();
    if let Some(found) = test(input) {
        return Some(Condition::Test(found));
    }
    input.back(mark);
    let is_open = match input.next()? {
        Token::ParenOpen => true,
        Token::Function(_) => false,
        _ => return None,
    };
    if is_open {
        let inside = input.mark();
        if let Some(inner) = read_deep(input, true, test, depth + 1) {
            input.skip_space();
            if input.is_done() || input.eat(&Token::ParenClose) {
                return Some(Condition::Group(Box::new(inner)));
            }
        }
        input.back(inside);
    }
    input.skip_block();
    let text = input.source(start).trim().to_owned();
    Some(Condition::Unknown(text))
}

/// A test of `@supports`.
#[derive(Clone, PartialEq, Debug)]
pub enum Support {
    /// A declaration as it was written, and whether it is valid.
    Declaration(String, bool),
    /// A function as it was written, and whether what it asks for is there.
    Function(String, bool),
}

impl Display for Support {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Support::Declaration(text, _) => write!(f, "({text})"),
            Support::Function(text, _) => f.write_str(text),
        }
    }
}

/// Reports whether a declaration is supported.
pub fn supports_declaration(name: &str, value: &str) -> bool {
    if name.starts_with("--") && name.len() > 2 {
        return parse::needs_element(&split(value)).is_some();
    }
    let Some(property) = Property::find(&name.to_ascii_lowercase()) else {
        return false;
    };
    let mut found = Vec::new();
    parse::parse(property, value, parse::Context::default(), &mut found)
}

/// Reports whether a selector is supported.
fn supports_selector(text: &str, namespaces: &Namespaces) -> bool {
    let pieces = split(text);
    let tokens: Vec<Token> = pieces.into_iter().map(|piece| piece.token).collect();
    SelectorList::is_supported_selector(&tokens, namespaces)
}

/// Reads the condition of `@supports`.
pub fn read_supports(input: &mut Input, namespaces: &Namespaces) -> Option<Condition<Support>> {
    let namespaces = namespaces.clone();
    let test = move |input: &mut Input| {
        let start = input.offset();
        match input.next()? {
            Token::ParenOpen => {
                input.skip_space();
                let inside = input.offset();
                let Token::Ident(name) = input.next()? else {
                    return None;
                };
                input.skip_space();
                if !input.eat(&Token::Colon) {
                    return None;
                }
                let from = input.offset();
                let end = input.skip_group();
                let value = input.between(from, end);
                let (value, _) = strip_important(value);
                let text = input.between(inside, end).trim().to_owned();
                let holds = supports_declaration(name, value);
                Some(Support::Declaration(text, holds))
            }
            Token::Function(name) => {
                let from = input.offset();
                let end = input.skip_group();
                let argument = input.between(from, end).trim();
                let holds = match name.to_ascii_lowercase().as_str() {
                    "selector" => supports_selector(argument, &namespaces),
                    "font-tech" => matches!(
                        argument.to_ascii_lowercase().as_str(),
                        "features-opentype"
                            | "variations"
                            | "color-colrv0"
                            | "color-colrv1"
                            | "color-cbdt"
                            | "color-sbix"
                            | "palettes"
                    ),
                    "font-format" => matches!(
                        argument.to_ascii_lowercase().as_str(),
                        "opentype" | "truetype" | "woff" | "woff2" | "collection"
                    ),
                    "at-rule" => {
                        let name = argument.trim_start_matches('@').to_ascii_lowercase();
                        crate::sheet::is_known_rule(&name)
                    }
                    "named-feature" => matches!(
                        argument.to_ascii_lowercase().as_str(),
                        "single-axis-scroll-container" | "anchor-position-follows-transforms"
                    ),
                    _ => return None,
                };
                let text = input.source(start).trim().to_owned();
                Some(Support::Function(text, holds))
            }
            _ => None,
        }
    };
    read(input, true, &test)
}

/// Reports whether what `@supports` asks for is supported. What is not known
/// is not, so that `not` of it holds.
pub fn is_supported(condition: &Condition<Support>) -> bool {
    match condition {
        Condition::Test(Support::Declaration(_, holds) | Support::Function(_, holds)) => *holds,
        Condition::Not(inner) => !is_supported(inner),
        Condition::And(list) => list.iter().all(is_supported),
        Condition::Or(list) => list.iter().any(is_supported),
        Condition::Group(inner) => is_supported(inner),
        Condition::Unknown(_) => false,
    }
}

/// Reads the text of a condition, as `CSS.supports()` takes it.
pub fn supports(text: &str) -> bool {
    let whole = |text: &str| {
        Input::with(text, |input| read_supports(input, &Namespaces::default()))
            .flatten()
            .is_some_and(|condition| is_supported(&condition))
    };
    whole(text) || whole(&format!("({text})"))
}

/// Splits `!important` from the end of a value.
pub fn strip_important(value: &str) -> (&str, bool) {
    let trimmed = value.trim_end();
    let Some(at) = trimmed.rfind('!') else {
        return (value, false);
    };
    let mut after = split(&trimmed[at + 1..])
        .into_iter()
        .filter(|piece| piece.token != Token::Whitespace);
    let is_important = matches!(
        (after.next().map(|piece| piece.token), after.next()),
        (Some(Token::Ident(name)), None) if name.eq_ignore_ascii_case("important")
    );
    if is_important {
        (&trimmed[..at], true)
    } else {
        (value, false)
    }
}
