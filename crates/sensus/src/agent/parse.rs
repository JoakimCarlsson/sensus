//! What the lines a user types stand for.

use json::{Json, object};
use tools::Tool;

/// The tools that also take a description in words, which a model or a search
/// for the text turns into a locator.
const DESCRIBED: [&str; 7] = [
    "click", "fill", "hover", "select", "check", "extract", "evaluate",
];
/// Elements a selector of one word can name.
const TAGS: [&str; 24] = [
    "a", "article", "aside", "body", "button", "div", "footer", "form", "h1", "h2", "h3", "header",
    "img", "input", "label", "li", "main", "nav", "option", "p", "select", "span", "table",
    "textarea",
];

/// What a line asks for.
#[derive(Debug)]
pub enum Line {
    /// Nothing.
    Empty,
    /// A tool with its arguments.
    Call(&'static str, Json),
    /// A command of the prompt, with what follows it.
    Command(String, String),
    /// A description for one tool.
    Described(&'static str, String),
    /// Words for a model.
    Said(String),
}

/// Reports whether a word is a ref such as `e3`.
fn is_ref(word: &str) -> bool {
    word.strip_prefix('e')
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// Reports whether words are a CSS selector rather than a description.
fn is_selector(text: &str) -> bool {
    if text.starts_with(['#', '.', '[', '*']) || text.contains(" > ") {
        return true;
    }
    !text.contains(' ') && (text.contains(['#', '[', '.', ':', '>']) || TAGS.contains(&text))
}

/// Removes quotes around a value.
fn unquoted(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inside) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inside;
        }
    }
    value
}

/// Returns the address a person means by a word such as `example.org`.
pub fn address(word: &str) -> String {
    if word.contains("://") || word.starts_with("about:") || word.starts_with("data:") {
        return word.to_owned();
    }
    let host = word.split(['/', ':']).next().unwrap_or("");
    let scheme = match host == "localhost" || host == "127.0.0.1" {
        true => "http",
        false => "https",
    };
    format!("{scheme}://{word}")
}

/// Sets an argument from its text, by the type the tool takes.
fn set(arguments: &mut Json, tool: &Tool, name: &str, text: &str) {
    let schema = tool.schema(true);
    let kind = schema.get("properties").get(name).get("type").as_str();
    let value = match kind {
        Some("integer") => text.parse::<f64>().map(Json::from).ok(),
        Some("boolean") => text.parse::<bool>().map(Json::from).ok(),
        Some("object") => Json::parse(text).ok(),
        _ => None,
    };
    arguments.set(name, value.unwrap_or_else(|| unquoted(text).into()));
}

/// Reads `key=value` pairs, whose values may have spaces. Returns nothing if the
/// text does not start with the name of an argument.
fn pairs(tool: &Tool, text: &str) -> Option<Json> {
    let mut starts: Vec<(usize, &str)> = tool
        .fields()
        .flat_map(|(name, _)| {
            let key = format!("{name}=");
            let found: Vec<usize> = text.match_indices(&key).map(|(at, _)| at).collect();
            found.into_iter().map(move |at| (at, name))
        })
        .filter(|(at, _)| *at == 0 || text[..*at].ends_with(' '))
        .collect();
    starts.sort_unstable_by_key(|(at, _)| *at);
    if starts.first().is_none_or(|(at, _)| *at != 0) {
        return None;
    }
    let mut arguments = object! {};
    for (index, (at, name)) in starts.iter().enumerate() {
        let end = starts.get(index + 1).map_or(text.len(), |(next, _)| *next);
        let value = text[at + name.len() + 1..end].trim();
        set(&mut arguments, tool, name, value);
    }
    Some(arguments)
}

/// Turns what follows the name of a tool into its arguments.
fn call(tool: &'static Tool, rest: &str) -> Line {
    let name = tool.name;
    if rest.is_empty() {
        return Line::Call(name, object! {});
    }
    if rest.starts_with('{')
        && let Ok(mut arguments) = Json::parse(rest)
        && (name != "evaluate" || !arguments.get("expression").is_null())
    {
        if name == "extract" && arguments.get("schema").is_null() {
            arguments = object! { "schema": arguments };
        }
        return Line::Call(name, arguments);
    }
    if let Some(arguments) = pairs(tool, rest) {
        return Line::Call(name, arguments);
    }
    let (first, more) = rest.split_once(' ').unwrap_or((rest, ""));
    let more = more.trim();
    let only = |key: &str, value: &str| {
        Line::Call(name, Json::Object(vec![(key.to_owned(), value.into())]))
    };
    let locator = |word: &str| {
        let key = if is_ref(word) { "ref" } else { "selector" };
        let mut arguments = object! {};
        arguments.set(key, word);
        arguments
    };
    match name {
        "goto" => only("url", &address(rest)),
        "search" => only("query", rest),
        "press" => only("key", rest),
        "tabs" | "cookies" => {
            let mut arguments = object! { "action": first };
            if !more.is_empty() {
                arguments.set("tab", more);
            }
            Line::Call(name, arguments)
        }
        "wait" => match rest.parse::<f64>() {
            Ok(time) => Line::Call(name, object! { "ms": time }),
            Err(_) if is_ref(rest) || is_selector(rest) => Line::Call(name, locator(rest)),
            Err(_) => only("text", rest),
        },
        "scroll" => match rest.parse::<f64>() {
            Ok(by) => Line::Call(name, object! { "y": by }),
            Err(_) => Line::Call(name, object! { "x": first, "y": more }),
        },
        "evaluate" => {
            let is_code = rest.contains(['.', '(', '=', ';', '[', '"', '\'', '+', '`'])
                || !rest.contains(' ');
            match is_code {
                true => only("expression", rest),
                false => Line::Described(name, rest.to_owned()),
            }
        }
        "extract" => match is_selector(rest) {
            true => Line::Call(name, object! { "schema": object! { "value": rest } }),
            false => Line::Described(name, rest.to_owned()),
        },
        "fill" | "select" if is_ref(first) || is_selector(first) => {
            let mut arguments = locator(first);
            arguments.set("value", unquoted(more));
            Line::Call(name, arguments)
        }
        _ if is_ref(rest) || is_selector(rest) => Line::Call(name, locator(rest)),
        _ if DESCRIBED.contains(&name) => Line::Described(name, rest.to_owned()),
        "markdown" | "html" | "links" => only("selector", rest),
        _ => only("selector", rest),
    }
}

/// Reads a line.
pub fn line(text: &str) -> Line {
    let text = text.trim();
    if text.is_empty() {
        return Line::Empty;
    }
    if let Some(code) = text.strip_prefix('!') {
        return Line::Call("evaluate", object! { "expression": code.trim() });
    }
    let Some(command) = text.strip_prefix('/') else {
        return Line::Said(text.to_owned());
    };
    let (name, rest) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    match Tool::named(name) {
        Some(tool) => call(tool, rest.trim()),
        None => Line::Command(name.to_owned(), rest.trim().to_owned()),
    }
}

/// Returns the arguments that find what a description names by its text, for use
/// without a model.
pub fn by_text(tool: &str, description: &str) -> Option<Json> {
    let value = |locator: &str, value: &str| object! { "text": locator, "value": value };
    match tool {
        "click" | "hover" | "check" => Some(object! { "text": description }),
        "fill" | "select" => description
            .split_once(" with ")
            .map(|(locator, given)| value(locator, unquoted(given))),
        _ => None,
    }
}
