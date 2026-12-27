//! Upper and lower case in languages with rules of their own.

use crate::value::Result;
use crate::vm::{Args, Vm};

/// The accent that is the dot of an i.
const DOT: char = '\u{307}';

/// Reports whether a letter has a dot that accents replace.
fn is_dotted(c: char) -> bool {
    let known = unicode::code_points("Soft_Dotted", None).unwrap_or_default();
    known
        .iter()
        .any(|(first, last)| (*first..=*last).contains(&c.into()))
}

/// Returns the place of the first accent above among those that belong to the
/// letter before `text`.
fn accent_above(text: &[char]) -> Option<usize> {
    let at = text
        .iter()
        .position(|c| matches!(unicode::combining_class(*c), 0 | 230))?;
    (unicode::combining_class(text[at]) == 230).then_some(at)
}

/// Prepares text of Turkish or Azerbaijani, so that the usual change of case
/// does the rest.
fn prepare_turkish(text: &[char], upper: bool) -> String {
    let mut result = String::new();
    let mut dropped = None;
    for (at, c) in text.iter().enumerate() {
        match c {
            'i' if upper => result.push('\u{130}'),
            '\u{130}' if !upper => result.push('i'),
            'I' if !upper => {
                let rest = &text[at + 1..];
                let above = accent_above(rest).filter(|above| rest[*above] == DOT);
                dropped = above.map(|above| at + 1 + above).or(dropped);
                result.push(if above.is_some() { 'i' } else { '\u{131}' });
            }
            _ if dropped == Some(at) => {}
            other => result.push(*other),
        }
    }
    result
}

/// Prepares text of Lithuanian, in which an i keeps its dot below accents.
fn prepare_lithuanian(text: &[char], upper: bool) -> String {
    let mut result = String::new();
    let mut dropped = None;
    for (at, c) in text.iter().enumerate() {
        let rest = &text[at + 1..];
        match c {
            _ if dropped == Some(at) => {}
            '\u{cc}' if !upper => result.push_str("i\u{307}\u{300}"),
            '\u{cd}' if !upper => result.push_str("i\u{307}\u{301}"),
            '\u{128}' if !upper => result.push_str("i\u{307}\u{303}"),
            'I' | 'J' | '\u{12e}' if !upper && accent_above(rest).is_some() => {
                result.push(*c);
                result.push(DOT);
            }
            other => {
                result.push(*other);
                let above = accent_above(rest).filter(|above| rest[*above] == DOT);
                if let Some(above) = above.filter(|_| upper && is_dotted(*other)) {
                    dropped = Some(at + 1 + above);
                }
            }
        }
    }
    result
}

impl Vm {
    /// Returns text prepared for the change of case in the language a program
    /// asks for, or nothing if it has no rules of its own.
    pub(in crate::builtins) fn prepare_case(
        &self,
        text: &str,
        args: &Args,
        upper: bool,
    ) -> Result<Option<String>> {
        let tags = self.read_tags(args.get(0))?;
        let Some(tag) = tags.first() else {
            return Ok(None);
        };
        let chars = || text.chars().collect::<Vec<char>>();
        Ok(match tag.language.as_str() {
            "az" | "tr" => Some(prepare_turkish(&chars(), upper)),
            "lt" => Some(prepare_lithuanian(&chars(), upper)),
            _ => None,
        })
    }
}
