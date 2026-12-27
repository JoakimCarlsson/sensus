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

/// Adds a text of a kind whose spaces at the ends are literals.
pub fn push_word(parts: &mut Vec<Part>, kind: &'static str, text: &str) {
    let word = text.trim();
    let start = text.len() - text.trim_start().len();
    push(parts, Part::new("literal", &text[..start]));
    push(parts, Part::new(kind, word));
    push(parts, Part::new("literal", &text[start + word.len()..]));
}

/// Joins the texts of parts.
pub fn join(parts: &[Part]) -> String {
    parts.iter().map(|part| part.text.as_str()).collect()
}
