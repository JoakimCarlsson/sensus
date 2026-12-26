//! Finding out the encoding of a page.

use crate::{Encoding, byte_order_mark};

/// How much of a page is searched for a declaration.
const PRESCAN: usize = 1024;

/// Decides the encoding of an HTML page from its first bytes.
///
/// A byte order mark wins, then `transport`, the encoding named by the server,
/// then a declaration in the page. Otherwise it is `fallback`.
pub fn sniff(bytes: &[u8], transport: Option<Encoding>, fallback: Encoding) -> Encoding {
    if let Some((encoding, _)) = byte_order_mark(bytes) {
        return encoding;
    }
    transport
        .or_else(|| prescan(&bytes[..bytes.len().min(PRESCAN)]))
        .unwrap_or(fallback)
}

/// Finds the encoding in a value such as `text/html; charset=utf-8`.
pub fn from_content_type(value: &str) -> Option<Encoding> {
    let bytes = value.as_bytes();
    let mut from = 0;
    loop {
        let found = bytes[from..]
            .windows(7)
            .position(|window| window.eq_ignore_ascii_case(b"charset"))?;
        let mut at = from + found + 7;
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if bytes.get(at) != Some(&b'=') {
            from = at;
            continue;
        }
        at += 1;
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let rest = value.get(at..)?;
        let label = match rest.chars().next()? {
            quote @ ('"' | '\'') => rest[1..].split_once(quote)?.0,
            _ => rest
                .split(|c: char| c.is_ascii_whitespace() || c == ';')
                .next()?,
        };
        return Encoding::for_label(label);
    }
}

/// Reports whether HTML treats the byte as white space.
fn is_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

/// Searches markup for a `meta` element that names an encoding.
fn prescan(bytes: &[u8]) -> Option<Encoding> {
    match bytes {
        [0x3c, 0, 0x3f, 0, 0x78, 0, ..] => return Some(Encoding::UTF_16LE),
        [0, 0x3c, 0, 0x3f, 0, 0x78, ..] => return Some(Encoding::UTF_16BE),
        _ => {}
    }
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        if rest.starts_with(b"<!--") {
            let end = rest[2..].windows(3).position(|window| window == b"-->")?;
            at += end + 5;
        } else if rest.len() > 5
            && rest[..5].eq_ignore_ascii_case(b"<meta")
            && (is_space(rest[5]) || rest[5] == b'/')
        {
            at += 5;
            if let Some(found) = meta(bytes, &mut at) {
                return Some(found);
            }
        } else if is_tag(rest) {
            at += rest
                .iter()
                .position(|byte| is_space(*byte) || *byte == b'>')?;
            while attribute(bytes, &mut at)?.is_some() {}
        } else if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            at += rest.iter().position(|byte| *byte == b'>')?;
        } else {
            at += 1;
        }
    }
    None
}

/// Reports whether bytes start with a start or end tag.
fn is_tag(rest: &[u8]) -> bool {
    let name = match rest {
        [b'<', b'/', byte, ..] | [b'<', byte, ..] => byte,
        _ => return false,
    };
    name.is_ascii_alphabetic()
}

/// Reads the attributes of a `meta` element.
fn meta(bytes: &[u8], at: &mut usize) -> Option<Encoding> {
    let mut seen: Vec<String> = Vec::new();
    let mut pragma = false;
    let mut needs_pragma = None;
    let mut charset = None;
    while let Some(Some((name, value))) = attribute(bytes, at) {
        if seen.contains(&name) {
            continue;
        }
        match name.as_str() {
            "http-equiv" => pragma |= value == "content-type",
            "content" if charset.is_none() => {
                if let Some(found) = from_content_type(&value) {
                    charset = Some(found);
                    needs_pragma = Some(true);
                }
            }
            "charset" => {
                charset = Encoding::for_label(&value);
                needs_pragma = Some(false);
            }
            _ => {}
        }
        seen.push(name);
    }
    if needs_pragma? && !pragma {
        return None;
    }
    match charset? {
        Encoding::UTF_16LE | Encoding::UTF_16BE => Some(Encoding::UTF_8),
        found if found.name() == "x-user-defined" => Encoding::for_label("windows-1252"),
        found => Some(found),
    }
}

/// An attribute in lower case.
type Pair = (String, String);

/// Reads an attribute. Returns `Some(None)` at the end of the tag and `None`
/// when the bytes end first.
fn attribute(bytes: &[u8], at: &mut usize) -> Option<Option<Pair>> {
    while is_space(*bytes.get(*at)?) || bytes[*at] == b'/' {
        *at += 1;
    }
    if bytes[*at] == b'>' {
        return Some(None);
    }
    let lower = |bytes: &[u8]| -> String {
        bytes
            .iter()
            .map(|byte| byte.to_ascii_lowercase() as char)
            .collect()
    };
    let start = *at;
    loop {
        match *bytes.get(*at)? {
            b'=' if *at > start => break,
            b'/' | b'>' => return Some(Some((lower(&bytes[start..*at]), String::new()))),
            byte if is_space(byte) => break,
            _ => *at += 1,
        }
    }
    let name = lower(&bytes[start..*at]);
    while is_space(*bytes.get(*at)?) {
        *at += 1;
    }
    if bytes[*at] != b'=' {
        return Some(Some((name, String::new())));
    }
    *at += 1;
    while is_space(*bytes.get(*at)?) {
        *at += 1;
    }
    let quote = bytes[*at];
    if quote == b'"' || quote == b'\'' {
        let start = *at + 1;
        let end = start + bytes[start..].iter().position(|byte| *byte == quote)?;
        *at = end + 1;
        return Some(Some((name, lower(&bytes[start..end]))));
    }
    let start = *at;
    while !is_space(*bytes.get(*at)?) && bytes[*at] != b'>' {
        *at += 1;
    }
    Some(Some((name, lower(&bytes[start..*at]))))
}
