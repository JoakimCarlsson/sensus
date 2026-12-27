//! Types of content such as `text/html;charset=utf-8`.

use std::fmt;

/// A type of content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mime {
    /// The type and subtype in lower case.
    pub essence: String,
    /// The parameters, with names in lower case.
    pub parameters: Vec<(String, String)>,
}

/// Reports whether a character may be in a name of the protocol.
pub fn is_token(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

/// Reports whether a text is a name of the protocol.
pub fn is_token_text(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_token)
}

/// The blanks of the protocol.
const BLANKS: [char; 4] = [' ', '\t', '\n', '\r'];

/// Reads a text in quotes that starts behind the first quote. Returns it with
/// what follows.
fn quoted(text: &str) -> (String, &str) {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return (out, &text[at + 1..]),
            '\\' => out.push(chars.next().map_or('\\', |(_, c)| c)),
            _ => out.push(c),
        }
    }
    (out, "")
}

impl Mime {
    /// Reads a type.
    pub fn parse(text: &str) -> Option<Mime> {
        let text = text.trim_matches(BLANKS);
        let (kind, rest) = text.split_once('/')?;
        let (subtype, mut rest) = match rest.find(';') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        };
        let subtype = subtype.trim_end_matches(BLANKS);
        if !is_token_text(kind) || !is_token_text(subtype) {
            return None;
        }
        let mut parameters: Vec<(String, String)> = Vec::new();
        while let Some(after) = rest.strip_prefix(';') {
            let after = after.trim_start_matches(BLANKS);
            let end = after.find([';', '=']).unwrap_or(after.len());
            let name = after[..end].to_ascii_lowercase();
            rest = &after[end..];
            let Some(value) = rest.strip_prefix('=') else {
                continue;
            };
            let value = if let Some(inner) = value.strip_prefix('"') {
                let (value, behind) = quoted(inner);
                rest = &behind[behind.find(';').unwrap_or(behind.len())..];
                value
            } else {
                let end = value.find(';').unwrap_or(value.len());
                rest = &value[end..];
                let value = value[..end].trim_end_matches(BLANKS);
                if value.is_empty() {
                    continue;
                }
                value.to_owned()
            };
            let is_plain = value
                .chars()
                .all(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}'));
            if is_token_text(&name)
                && is_plain
                && !parameters.iter().any(|(known, _)| *known == name)
            {
                parameters.push((name, value));
            }
        }
        Some(Mime {
            essence: format!("{kind}/{subtype}").to_ascii_lowercase(),
            parameters,
        })
    }

    /// Reads the type from all headers that name one, of which later ones win.
    pub fn from_headers<'t>(values: impl Iterator<Item = &'t str>) -> Option<Mime> {
        let mut found: Option<Mime> = None;
        let mut charset: Option<String> = None;
        for part in values.flat_map(split_list) {
            let Some(mut read) = Mime::parse(part).filter(|read| read.essence != "*/*") else {
                continue;
            };
            let own = read.parameter("charset").map(str::to_owned);
            if found
                .as_ref()
                .is_some_and(|found| found.essence == read.essence)
                && own.is_none()
            {
                if let Some(charset) = &charset {
                    read.parameters
                        .push(("charset".to_owned(), charset.clone()));
                }
            } else {
                charset = own;
            }
            found = Some(read);
        }
        found
    }

    /// Returns a parameter.
    pub fn parameter(&self, name: &str) -> Option<&str> {
        let mut parameters = self.parameters.iter();
        let found = parameters.find(|(known, _)| known == name);
        found.map(|(_, value)| value.as_str())
    }

    /// Reports whether the content is XML.
    pub fn is_xml(&self) -> bool {
        self.essence.ends_with("+xml") || ["text/xml", "application/xml"].contains(&&*self.essence)
    }

    /// Reports whether the content is JSON.
    pub fn is_json(&self) -> bool {
        self.essence.ends_with("+json")
            || ["text/json", "application/json"].contains(&&*self.essence)
    }

    /// Reports whether the content is a script.
    pub fn is_script(&self) -> bool {
        const NAMES: [&str; 16] = [
            "application/ecmascript",
            "application/javascript",
            "application/x-ecmascript",
            "application/x-javascript",
            "text/ecmascript",
            "text/javascript",
            "text/javascript1.0",
            "text/javascript1.1",
            "text/javascript1.2",
            "text/javascript1.3",
            "text/javascript1.4",
            "text/javascript1.5",
            "text/jscript",
            "text/livescript",
            "text/x-ecmascript",
            "text/x-javascript",
        ];
        NAMES.contains(&&*self.essence)
    }
}

/// Splits a header at commas that are not in quotes.
pub fn split_list(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut in_quotes, mut is_escaped) = (0, false, false);
    for (at, c) in text.char_indices() {
        match c {
            _ if is_escaped => is_escaped = false,
            '\\' if in_quotes => is_escaped = true,
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                parts.push(text[start..at].trim_matches([' ', '\t']));
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim_matches([' ', '\t']));
    parts
}

impl fmt::Display for Mime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.essence)?;
        for (name, value) in &self.parameters {
            if is_token_text(value) {
                write!(f, ";{name}={value}")?;
            } else {
                let value = value.replace('\\', "\\\\").replace('"', "\\\"");
                write!(f, ";{name}=\"{value}\"")?;
            }
        }
        Ok(())
    }
}

/// Returns the type files with a name have, or nothing if that is not known.
pub fn kind_for_name(name: &str) -> &'static str {
    const KINDS: [(&str, &str); 32] = [
        ("avif", "image/avif"),
        ("bmp", "image/bmp"),
        ("css", "text/css"),
        ("csv", "text/csv"),
        ("doc", "application/msword"),
        ("gif", "image/gif"),
        ("gz", "application/gzip"),
        ("htm", "text/html"),
        ("html", "text/html"),
        ("ico", "image/x-icon"),
        ("jpeg", "image/jpeg"),
        ("jpg", "image/jpeg"),
        ("js", "text/javascript"),
        ("json", "application/json"),
        ("md", "text/markdown"),
        ("mjs", "text/javascript"),
        ("mp3", "audio/mpeg"),
        ("mp4", "video/mp4"),
        ("pdf", "application/pdf"),
        ("png", "image/png"),
        ("svg", "image/svg+xml"),
        ("tar", "application/x-tar"),
        ("txt", "text/plain"),
        ("wasm", "application/wasm"),
        ("wav", "audio/wav"),
        ("webm", "video/webm"),
        ("webp", "image/webp"),
        ("woff", "font/woff"),
        ("woff2", "font/woff2"),
        ("xhtml", "application/xhtml+xml"),
        ("xml", "text/xml"),
        ("zip", "application/zip"),
    ];
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    let end = end.to_ascii_lowercase();
    let known = KINDS.iter().find(|(known, _)| *known == end);
    known.map_or("", |(_, kind)| kind)
}
