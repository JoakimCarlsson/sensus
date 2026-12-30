//! Markers: processing instructions that name a part of a document, which
//! templates can put something else in place of.

use crate::names::{is_allowed, is_name};
use dom::{Kind, NodeRef, Tree};

/// Reads the reference at the start of a text, after its `&`. Returns the
/// character it stands for and what comes after it.
fn read_reference(text: &str) -> Option<(char, &str)> {
    let (name, rest) = text.split_once(';')?;
    let of_digits = |digits: &str, radix: u32| {
        let is_number = digits.chars().all(|c| c.is_digit(radix));
        let code = u32::from_str_radix(digits, radix)
            .ok()
            .filter(|_| is_number);
        code.and_then(char::from_u32).filter(|c| is_allowed(*c))
    };
    let found = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => match name.strip_prefix("#x") {
            Some(digits) => of_digits(digits, 16)?,
            None => of_digits(name.strip_prefix('#')?, 10)?,
        },
    };
    Some((found, rest))
}

/// Returns the value an attribute has as it is written, or nothing if it is not
/// well-formed.
fn read_value(written: &str) -> Option<String> {
    if written.contains(|c| c == '<' || !is_allowed(c)) {
        return None;
    }
    let mut value = String::with_capacity(written.len());
    let mut rest = written;
    while let Some((before, after)) = rest.split_once('&') {
        value.push_str(before);
        let (c, more) = read_reference(after)?;
        value.push(c);
        rest = more;
    }
    value.push_str(rest);
    Some(value)
}

/// Returns the names and values of the attributes in the data of a processing
/// instruction, or nothing if something in it is no attribute or a name comes
/// twice.
pub fn instruction_attributes(data: &str) -> Vec<(String, String)> {
    let is_space = |c: char| matches!(c, '\t' | '\n' | '\r' | ' ');
    let mut found: Vec<(String, String)> = Vec::new();
    let mut rest = data.trim_matches(is_space);
    while !rest.is_empty() {
        let read = rest.split_once('=').and_then(|(name, after)| {
            let name = name.trim_end_matches(is_space);
            let after = after.trim_start_matches(is_space);
            let quote = after.chars().next().filter(|c| "\"'".contains(*c))?;
            let (value, next) = after[1..].split_once(quote)?;
            let is_apart = next.is_empty() || next.starts_with(is_space);
            let is_new = !found.iter().any(|(known, _)| known == name);
            let value = read_value(value).filter(|_| is_name(name) && is_apart && is_new)?;
            Some((name.to_owned(), value, next))
        });
        let Some((name, value, next)) = read else {
            return Vec::new();
        };
        found.push((name, value));
        rest = next.trim_start_matches(is_space);
    }
    found
}

/// Returns what a node is as a marker, such as `start`, or nothing if it is no
/// processing instruction.
fn target_of(node: NodeRef) -> Option<&'static str> {
    let text = node.as_character()?;
    (node.kind() == Kind::Instruction).then(|| text.name.as_str())
}

/// Reports whether a marker has a name.
fn is_named(node: NodeRef, name: &str) -> bool {
    node.as_character().is_some_and(|text| {
        let data = text.data();
        let mut attributes = instruction_attributes(&data).into_iter();
        attributes.any(|(own, value)| own == "name" && value == name)
    })
}

/// Returns the markers at the start and the end of the part of a document that
/// has a name. Both are the same if the part is only a place, and the end is
/// missing if it goes on to the end of its parent.
pub fn find(scope: NodeRef, name: &str) -> Option<(NodeRef, Option<NodeRef>)> {
    let start = scope.descendants().find(|node| {
        let is_marker = matches!(target_of(*node), Some("marker" | "start"));
        is_marker && is_named(*node, name)
    })?;
    if target_of(start) == Some("marker") {
        return Some((start, Some(start)));
    }
    let mut depth = 0u32;
    let mut after = std::iter::successors(start.next(), |node| node.next());
    let end = after.find(|node| match target_of(*node) {
        Some("start") => {
            depth += 1;
            false
        }
        Some("end") if depth == 0 => true,
        Some("end") => {
            depth -= 1;
            false
        }
        _ => false,
    });
    Some((start, end))
}
