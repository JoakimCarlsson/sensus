//! Texts made of parts that programs can tell apart.

/// A part of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// What it is, as `formatToParts` names it.
    pub kind: &'static str,
    /// Its text.
    pub text: String,
    /// What of a range it belongs to: `startRange`, `endRange` or `shared`.
    pub source: &'static str,
}

impl Part {
    /// Makes a part.
    pub fn new(kind: &'static str, text: impl Into<String>) -> Part {
        Part {
            kind,
            text: text.into(),
            source: "shared",
        }
    }
}

/// Adds a part, joining literals that follow each other.
pub fn push(parts: &mut Vec<Part>, part: Part) {
    if part.text.is_empty() {
        return;
    }
    match parts.last_mut() {
        Some(last)
            if last.kind == "literal" && part.kind == "literal" && last.source == part.source =>
        {
            last.text.push_str(&part.text);
        }
        _ => parts.push(part),
    }
}

/// Adds a text of a kind whose spaces and marks for the direction of text at
/// the ends are literals.
pub fn push_word(parts: &mut Vec<Part>, kind: &'static str, text: &str) {
    let is_edge = |c: char| c.is_whitespace() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}');
    let word = text.trim_matches(is_edge);
    let start = text.len() - text.trim_start_matches(is_edge).len();
    push(parts, Part::new("literal", &text[..start]));
    push(parts, Part::new(kind, word));
    push(parts, Part::new("literal", &text[start + word.len()..]));
}

/// Writes a pattern with parts in place of `{0}`, `{1}` and so on.
pub fn fill(pattern: &str, mut slot: impl FnMut(usize) -> Vec<Part>) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut rest = pattern;
    while let Some((before, after)) = rest.split_once('{') {
        push(&mut parts, Part::new("literal", before));
        let (number, after) = after.split_once('}').unwrap_or((after, ""));
        let inner = slot(number.parse().unwrap_or(0));
        inner.into_iter().for_each(|part| push(&mut parts, part));
        rest = after;
    }
    push(&mut parts, Part::new("literal", rest));
    parts
}

/// Joins the texts of parts.
pub fn join(parts: &[Part]) -> String {
    parts.iter().map(|part| part.text.as_str()).collect()
}
