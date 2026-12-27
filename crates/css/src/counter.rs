//! The descriptors of `@counter-style`, CSS Counter Styles Level 3.

use crate::{Token, Tokenizer, Word};

/// Reports whether a name can be a symbol or the name of a style.
fn is_custom(name: &str) -> bool {
    !Word::find(name).is_some_and(|word| word.is_global() || word == Word::DEFAULT)
}

/// Reports whether a token is a symbol, a string or a name.
fn is_symbol(token: &Token) -> bool {
    match token {
        Token::String(_) => true,
        Token::Ident(name) => is_custom(name),
        _ => false,
    }
}

/// Reports whether a token names a counter style.
fn is_style_name(token: &Token) -> bool {
    matches!(token, Token::Ident(name) if is_custom(name) && !name.eq_ignore_ascii_case("none"))
}

/// Returns a bound of a range, the given one for `infinite`.
fn bound(token: &Token, endless: f64) -> Option<f64> {
    match token {
        Token::Number(number, true) => Some(*number),
        Token::Ident(name) if name.eq_ignore_ascii_case("infinite") => Some(endless),
        _ => None,
    }
}

/// Reports whether a text is a value of a descriptor. A descriptor that is not
/// known has none.
pub fn is_valid(name: &str, value: &str) -> bool {
    let tokens: Vec<Token> = Tokenizer::new(value)
        .filter(|token| *token != Token::Whitespace)
        .collect();
    let parts = || tokens.split(|token| *token == Token::Comma);
    match (name, tokens.as_slice()) {
        (_, []) => false,
        ("system", [Token::Ident(first), rest @ ..]) => {
            match (first.to_ascii_lowercase().as_str(), rest) {
                ("cyclic" | "numeric" | "alphabetic" | "symbolic" | "additive", []) => true,
                ("fixed", [] | [Token::Number(_, true)]) => true,
                ("extends", [name]) => is_style_name(name),
                _ => false,
            }
        }
        ("symbols", all) => all.iter().all(is_symbol),
        ("negative", [_] | [_, _]) => tokens.iter().all(is_symbol),
        ("prefix" | "suffix", [symbol]) => is_symbol(symbol),
        ("pad", [Token::Number(count, true), symbol] | [symbol, Token::Number(count, true)]) => {
            *count >= 0.0 && is_symbol(symbol)
        }
        ("fallback", [name]) => is_style_name(name),
        ("speak-as", [Token::Ident(_)]) => true,
        ("range", [Token::Ident(auto)]) if auto.eq_ignore_ascii_case("auto") => true,
        ("range", _) => parts().all(|part| match part {
            [low, high] => bound(low, f64::NEG_INFINITY)
                .zip(bound(high, f64::INFINITY))
                .is_some_and(|(low, high)| low <= high),
            _ => false,
        }),
        ("additive-symbols", _) => {
            let mut last = f64::INFINITY;
            parts().all(|part| match part {
                [Token::Number(weight, true), symbol] | [symbol, Token::Number(weight, true)] => {
                    let is_lower = *weight >= 0.0 && *weight < last;
                    last = *weight;
                    is_lower && is_symbol(symbol)
                }
                _ => false,
            })
        }
        _ => false,
    }
}

/// Reports whether a program may give a descriptor of a rule a new value: a
/// valid one that keeps the algorithm and leaves the rule enough symbols.
pub fn may_set(list: &[(Box<str>, Box<str>)], name: &str, value: &str) -> bool {
    let get = |wanted: &str| {
        let found = list.iter().find(|(known, _)| **known == *wanted);
        found.map(|(_, value)| &**value)
    };
    let algorithm = |system: &str| {
        let first = system.split_whitespace().next();
        first.unwrap_or("symbolic").to_ascii_lowercase()
    };
    let current = algorithm(get("system").unwrap_or("symbolic"));
    let symbols = || Tokenizer::new(value).filter(|token| *token != Token::Whitespace);
    is_valid(name, value)
        && match name {
            "system" => algorithm(value) == current,
            "symbols" if current == "extends" => false,
            "additive-symbols" => current != "extends",
            "symbols" if matches!(current.as_str(), "numeric" | "alphabetic") => {
                symbols().nth(1).is_some()
            }
            _ => true,
        }
}
