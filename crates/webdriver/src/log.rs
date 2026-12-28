//! Entries of the log.

use crate::values::{show_call, tidy};
use json::{Json, object};

/// Returns how important something written to the console is.
fn level_of(method: &str) -> &'static str {
    match method {
        "error" | "assert" => "error",
        "debug" | "trace" => "debug",
        "warn" | "warning" => "warn",
        _ => "info",
    }
}

/// Returns the name of the method of the console.
fn method_of(kind: &str) -> &str {
    match kind {
        "warning" => "warn",
        "startGroup" => "group",
        "startGroupCollapsed" => "groupCollapsed",
        "endGroup" => "groupEnd",
        kind => kind,
    }
}

/// Describes where functions were called, if that is known.
fn show_stack(trace: &Json) -> Option<Json> {
    if trace.is_null() {
        return None;
    }
    let frames = trace.get("callFrames").items().iter().map(show_call);
    Some(object! { "callFrames": Json::Array(frames.collect()) })
}

/// Describes something a page wrote to the console.
pub fn show_logged(params: &Json, source: Json, time: f64) -> Json {
    let args = params.get("args").items().iter().map(|arg| {
        let mut value = arg.get("deepSerializedValue").clone();
        tidy(&mut value);
        value
    });
    let args: Vec<Json> = args.collect();
    let kind = params.get("type").as_str().unwrap_or("log");
    let mut shown = object! {
        "level": level_of(kind),
        "source": source,
        "text": text_of(&args),
        "timestamp": time,
        "type": "console",
        "method": method_of(kind),
        "args": args,
    };
    if let Some(stack) = show_stack(params.get("stackTrace")) {
        shown.set("stackTrace", stack);
    }
    shown
}

/// Describes an error nobody handled.
pub fn show_thrown(details: &Json, source: Json, time: f64) -> Json {
    let text = details.get("message").as_str();
    let text = text.or(details.get("text").as_str()).unwrap_or("");
    let mut shown = object! {
        "level": "error",
        "source": source,
        "text": text,
        "timestamp": time,
        "type": "javascript",
    };
    if let Some(stack) = show_stack(details.get("stackTrace")) {
        shown.set("stackTrace", stack);
    }
    shown
}

/// Returns a value as the console shows it.
fn plain(value: &Json) -> String {
    let kind = value.get("type").as_str().unwrap_or("");
    let own = value.get("value");
    if own.is_null() {
        return kind.to_owned();
    }
    let count = own.items().len();
    match kind {
        "string" | "number" | "boolean" | "bigint" => match own.as_str() {
            Some(text) => text.to_owned(),
            None => own.to_string(),
        },
        "regexp" => {
            let part = |name: &str| own.get(name).as_str().unwrap_or("");
            format!("/{}/{}", part("pattern"), part("flags"))
        }
        "date" => own.as_str().unwrap_or("").to_owned(),
        "object" => format!("Object({count})"),
        "array" => format!("Array({count})"),
        "map" => format!("Map({count})"),
        "set" => format!("Set({count})"),
        kind => kind.to_owned(),
    }
}

/// Returns a value as JSON, as far as it can be one.
fn as_json(value: &Json) -> String {
    let own = value.get("value");
    match value.get("type").as_str() {
        Some("bigint") => format!("{}n", own.as_str().unwrap_or("")),
        Some("number") => plain(value),
        Some("date" | "string") => own.to_string(),
        Some("object") => {
            let members = own.items().iter().map(|pair| match pair.items() {
                [name, value] => format!("{name}:{}", as_json(value)),
                _ => String::new(),
            });
            format!("{{{}}}", members.collect::<Vec<_>>().join(","))
        }
        Some("array") => {
            let items = own.items().iter().map(as_json);
            format!("[{}]", items.collect::<Vec<_>>().join(","))
        }
        _ => plain(value),
    }
}

/// Returns the number at the start of a text.
fn number_in(text: &str, is_whole: bool) -> String {
    let text = text.trim_start();
    let mut end = 0;
    let mut has_dot = is_whole;
    for (at, letter) in text.char_indices() {
        let fits = letter.is_ascii_digit()
            || at == 0 && matches!(letter, '-' | '+')
            || letter == '.' && !std::mem::replace(&mut has_dot, true);
        if !fits {
            break;
        }
        end = at + letter.len_utf8();
    }
    match text[..end].parse::<f64>() {
        Ok(number) => Json::from(number).to_string(),
        Err(_) => "NaN".to_owned(),
    }
}

/// Returns the text of an entry, with values in the places the first one names.
fn text_of(args: &[Json]) -> String {
    let joined = || {
        let texts: Vec<String> = args.iter().map(plain).collect();
        texts.join(" ")
    };
    let Some(format) = args.first() else {
        return String::new();
    };
    let format = match format.get("type").as_str() {
        Some("string") => format.get("value").as_str().unwrap_or(""),
        _ => return joined(),
    };
    let mut values = args[1..].iter();
    let mut text = String::new();
    let mut rest = format;
    while let Some(at) = rest.find('%') {
        let kind = rest[at + 1..].chars().next();
        let Some(kind) = kind.filter(|kind| "sdifoOc".contains(*kind)) else {
            text.push_str(&rest[..=at]);
            rest = &rest[at + 1..];
            continue;
        };
        text.push_str(&rest[..at]);
        rest = &rest[at + 2..];
        let Some(value) = values.next() else {
            return joined();
        };
        let is_countable = matches!(
            value.get("type").as_str(),
            Some("bigint" | "number" | "string")
        );
        match kind {
            's' => text.push_str(&plain(value)),
            'd' | 'i' | 'f' if is_countable => {
                text.push_str(&number_in(&plain(value), kind != 'f'));
            }
            'd' | 'i' | 'f' => text.push_str("NaN"),
            _ => text.push_str(&as_json(value)),
        }
    }
    text.push_str(rest);
    for value in values {
        text.push(' ');
        text.push_str(&plain(value));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::text_of;
    use json::Json;

    #[test]
    fn values_go_where_the_text_says() {
        let args = r#"[{"type":"string","value":"%s is %d, %o"},{"type":"string","value":"a"},
            {"type":"number","value":4.5},{"type":"object","value":[["b",{"type":"number","value":1}]]}]"#;
        let args = Json::parse(args).unwrap();
        assert_eq!(text_of(args.items()), r#"a is 4, {"b":1}"#);
    }
}
