//! Text directives: the parts of a text that the fragment of an address asks
//! to be shown, as in `#:~:text=words`.

use dom::{NodeRef, name};

/// What starts the directives in a fragment.
const DELIMITER: &str = ":~:";

/// A part of a text as a directive asks for it.
#[derive(Debug)]
pub struct TextDirective {
    /// What has to come before, empty for anything.
    prefix: Vec<char>,
    /// How the part starts.
    start: Vec<char>,
    /// How it ends, empty when the start is all of it.
    end: Vec<char>,
    /// What has to come after, empty for anything.
    suffix: Vec<char>,
}

/// A character of the text of a document and where it is.
struct Place {
    /// The character in small letters, a space for any run of white space.
    c: char,
    /// The text node.
    node: NodeRef,
    /// The first of its units in the node.
    from: u32,
    /// The unit after its last one.
    to: u32,
}

/// Splits a fragment into the part that names an element and the text
/// directives after it.
pub fn split(fragment: &str) -> (&str, Vec<TextDirective>) {
    let Some((element, directives)) = fragment.split_once(DELIMITER) else {
        return (fragment, Vec::new());
    };
    let found = directives
        .split('&')
        .filter_map(|part| parse(part.strip_prefix("text=")?));
    (element, found.collect())
}

/// Reads the value of one `text=` directive: `prefix-,start,end,-suffix`, all
/// but the start optional.
fn parse(value: &str) -> Option<TextDirective> {
    let decoded = |part: &str| {
        let bytes = url::percent_decode(part.as_bytes());
        normalized(&String::from_utf8_lossy(&bytes))
    };
    let mut parts: Vec<&str> = value.split(',').collect();
    let prefix = parts
        .first()
        .and_then(|part| part.strip_suffix('-'))
        .map(decoded);
    if prefix.is_some() {
        parts.remove(0);
    }
    let suffix = parts
        .last()
        .and_then(|part| part.strip_prefix('-'))
        .map(decoded);
    if suffix.is_some() {
        parts.pop();
    }
    let (start, end) = match parts[..] {
        [start] => (decoded(start), Vec::new()),
        [start, end] => (decoded(start), decoded(end)),
        _ => return None,
    };
    (!start.is_empty()).then(|| TextDirective {
        prefix: prefix.unwrap_or_default(),
        start,
        end,
        suffix: suffix.unwrap_or_default(),
    })
}

/// Returns a text in small letters with every run of white space as one space
/// and none at its ends.
fn normalized(text: &str) -> Vec<char> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    words.join(" ").chars().collect()
}

/// Returns the characters of the text a document shows.
fn places(document: NodeRef) -> Vec<Place> {
    let mut places: Vec<Place> = Vec::new();
    for node in dom::Tree::descendants(document) {
        let Some(text) = node.as_text() else {
            continue;
        };
        let is_unseen = node.parent().is_some_and(|parent| {
            [name::script, name::style, name::title]
                .iter()
                .any(|own| parent.is_html(*own))
        });
        if is_unseen {
            continue;
        }
        let mut at = 0;
        for c in text.chars() {
            let from = at;
            at += c.len_utf16() as u32;
            let c = if c.is_whitespace() {
                ' '
            } else {
                c.to_lowercase().next().unwrap_or(c)
            };
            if c == ' ' && places.last().is_some_and(|last| last.c == ' ') {
                continue;
            }
            places.push(Place {
                c,
                node,
                from,
                to: at,
            });
        }
    }
    places
}

/// Reports whether words can start or end at a place of a text.
fn is_boundary(places: &[Place], at: usize) -> bool {
    at == 0
        || at >= places.len()
        || !places[at - 1].c.is_alphanumeric()
        || !places[at].c.is_alphanumeric()
}

/// Returns where some words are next in a text, from a place on.
fn find(places: &[Place], words: &[char], from: usize) -> Option<usize> {
    let last = places.len().checked_sub(words.len())?;
    (from..=last).find(|&at| {
        places[at..at + words.len()]
            .iter()
            .map(|place| place.c)
            .eq(words.iter().copied())
            && is_boundary(places, at)
            && is_boundary(places, at + words.len())
    })
}

/// Returns the first and the place after the last character a directive asks
/// for.
fn range(places: &[Place], wanted: &TextDirective) -> Option<(usize, usize)> {
    let is_space = |at: &usize| places.get(*at).is_some_and(|place| place.c == ' ');
    let mut from = 0;
    loop {
        let start = find(places, &wanted.start, from)?;
        from = start + 1;
        let before = start - usize::from(start > 0 && is_space(&(start - 1)));
        let has_prefix = before >= wanted.prefix.len()
            && places[before - wanted.prefix.len()..before]
                .iter()
                .map(|place| place.c)
                .eq(wanted.prefix.iter().copied());
        if !has_prefix {
            continue;
        }
        let mut end = start + wanted.start.len();
        if !wanted.end.is_empty() {
            end = find(places, &wanted.end, end)? + wanted.end.len();
        }
        let after = end + usize::from(is_space(&end));
        if wanted.suffix.is_empty() || find(places, &wanted.suffix, after) == Some(after) {
            return Some((start, end));
        }
    }
}

/// Returns the parts of the text nodes of a document that directives ask for,
/// each as a node with the units it starts and ends at.
pub fn spans(document: NodeRef, directives: &[TextDirective]) -> Vec<(NodeRef, u32, u32)> {
    let places = places(document);
    let mut spans: Vec<(NodeRef, u32, u32)> = Vec::new();
    for (start, end) in directives.iter().filter_map(|own| range(&places, own)) {
        for run in places[start..end].chunk_by(|a, b| a.node == b.node) {
            spans.push((run[0].node, run[0].from, run[run.len() - 1].to));
        }
    }
    spans
}
