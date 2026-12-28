//! Character references such as `&amp;` and `&#38;`.

/// All named references, one to a line and sorted; see `tools/entities.py`.
static TABLE: &str = include_str!("entities.txt");

/// The longest name that works without a semicolon.
const LONGEST_BARE: usize = 6;

/// The result of looking at the text after an ampersand.
pub(crate) enum Reference {
    /// A reference: its replacement and the bytes it took after the ampersand.
    Found(Replacement, usize),
    /// Just an ampersand.
    None,
    /// The input ends too early to tell.
    Unsure,
}

/// What a reference stands for.
pub(crate) enum Replacement {
    /// One character, from a number.
    Char(char),
    /// One or two characters, from a name.
    Str(&'static str),
}

impl Replacement {
    /// Appends the replacement to `out`.
    pub(crate) fn push_to(&self, out: &mut String) {
        match self {
            Replacement::Char(value) => out.push(*value),
            Replacement::Str(value) => out.push_str(value),
        }
    }
}

/// Returns all names that end with a semicolon, without it, and what they stand
/// for.
pub fn entities() -> impl Iterator<Item = (&'static str, &'static str)> {
    TABLE.lines().filter_map(|line| {
        let (name, value) = line.split_once(' ')?;
        let value = match value {
            "\\n" => "\n",
            "\\t" => "\t",
            value => value,
        };
        Some((name.strip_suffix(';')?, value))
    })
}

/// Finds a name, with its semicolon if it has one, in the table.
fn lookup(name: &str) -> Option<&'static str> {
    let bytes = TABLE.as_bytes();
    let (mut low, mut high) = (0, bytes.len());
    while low < high {
        let middle = (low + high) / 2;
        let start = bytes[low..middle]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(low, |at| low + at + 1);
        let end = middle + bytes[middle..].iter().position(|byte| *byte == b'\n')?;
        let line = &TABLE[start..end];
        let (key, value) = line.split_once(' ')?;
        match name.cmp(key) {
            std::cmp::Ordering::Equal => {
                return Some(match value {
                    "\\n" => "\n",
                    "\\t" => "\t",
                    value => value,
                });
            }
            std::cmp::Ordering::Less => high = start,
            std::cmp::Ordering::Greater => low = end + 1,
        }
    }
    None
}

/// Reads the reference at the start of `rest`, the text after an ampersand.
///
/// `attribute` applies the exception for old-style references in attribute
/// values, and `complete` says that no more input follows `rest`.
pub(crate) fn read(rest: &str, attribute: bool, complete: bool) -> Reference {
    let bytes = rest.as_bytes();
    match bytes.first() {
        Some(b'#') => return read_number(rest, complete),
        Some(byte) if byte.is_ascii_alphanumeric() => {}
        Some(_) => return Reference::None,
        None if complete => return Reference::None,
        None => return Reference::Unsure,
    }
    let run = bytes
        .iter()
        .position(|byte| !byte.is_ascii_alphanumeric())
        .unwrap_or(bytes.len());
    if run == bytes.len() && !complete && run < 40 {
        return Reference::Unsure;
    }
    if bytes.get(run) == Some(&b';')
        && let Some(value) = lookup(&rest[..=run])
    {
        return Reference::Found(Replacement::Str(value), run + 1);
    }
    for length in (2..=run.min(LONGEST_BARE)).rev() {
        let Some(value) = lookup(&rest[..length]) else {
            continue;
        };
        let next = bytes.get(length);
        if attribute && next.is_some_and(|byte| *byte == b'=' || byte.is_ascii_alphanumeric()) {
            return Reference::None;
        }
        return Reference::Found(Replacement::Str(value), length);
    }
    Reference::None
}

/// Reads a numeric reference; `rest` starts with the number sign.
fn read_number(rest: &str, complete: bool) -> Reference {
    let bytes = rest.as_bytes();
    let hex = matches!(bytes.get(1), Some(b'x' | b'X'));
    let (start, radix) = if hex { (2, 16) } else { (1, 10) };
    let mut at = start;
    let mut code = 0u32;
    while let Some(digit) = bytes
        .get(at)
        .and_then(|byte| (*byte as char).to_digit(radix))
    {
        code = code.saturating_mul(radix).saturating_add(digit);
        at += 1;
    }
    if at >= bytes.len() && !complete {
        return Reference::Unsure;
    }
    if at == start {
        return Reference::None;
    }
    if bytes.get(at) == Some(&b';') {
        at += 1;
    }
    Reference::Found(Replacement::Char(from_code(code)), at)
}

/// Maps the number of a reference to its character, as old pages expect.
fn from_code(code: u32) -> char {
    const WINDOWS: [u32; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039,
        0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014,
        0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    let code = match code {
        0 => 0xfffd,
        0x80..=0x9f => WINDOWS[code as usize - 0x80],
        other => other,
    };
    char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// Replaces the references in a complete attribute value, and NUL characters.
pub(crate) fn decode_attribute(value: &str) -> Box<str> {
    decode(value, true)
}

/// Replaces the references in a complete text, and NUL characters.
pub fn decode_text(text: &str) -> Box<str> {
    decode(text, false)
}

/// Replaces the references in a complete text or attribute value, and NUL
/// characters.
fn decode(value: &str, is_attribute: bool) -> Box<str> {
    let special = |byte: &u8| matches!(byte, b'&' | 0);
    let Some(mut next) = value.as_bytes().iter().position(special) else {
        return value.into();
    };
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    loop {
        out.push_str(&rest[..next]);
        let null = rest.as_bytes()[next] == 0;
        rest = &rest[next + 1..];
        if null {
            out.push(char::REPLACEMENT_CHARACTER);
        } else if let Reference::Found(replacement, length) = read(rest, is_attribute, true) {
            replacement.push_to(&mut out);
            rest = &rest[length..];
        } else {
            out.push('&');
        }
        match rest.as_bytes().iter().position(special) {
            Some(at) => next = at,
            None => break,
        }
    }
    out.push_str(rest);
    out.into()
}
