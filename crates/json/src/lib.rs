//! JSON values as the protocols and the command line use them.

use std::fmt::{self, Write};

/// Nesting beyond this depth is refused.
const MAX_DEPTH: usize = 512;

/// A JSON value. Objects keep the order of their members.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Json {
    /// `null`
    #[default]
    Null,
    /// `true` or `false`
    Bool(bool),
    /// Any number.
    Number(f64),
    /// A string.
    String(String),
    /// An array.
    Array(Vec<Json>),
    /// An object, as its members in order.
    Object(Vec<(String, Json)>),
}

ipc::pack_enum!(Json {
    0 => Null,
    1 => Bool(value),
    2 => Number(value),
    3 => String(value),
    4 => Array(items),
    5 => Object(members),
});

/// Says where a text stops being JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Byte offset of the first problem.
    pub at: usize,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid JSON at byte {}", self.at)
    }
}

impl std::error::Error for ParseError {}

impl Json {
    /// Parses a complete JSON text.
    ///
    /// # Errors
    ///
    /// Fails when `text` is not one JSON value with optional white space
    /// around it, or nests too deeply.
    pub fn parse(text: &str) -> Result<Json, ParseError> {
        let mut parser = Parser { text, at: 0 };
        let value = parser.value(0)?;
        parser.space();
        if parser.at == text.len() {
            Ok(value)
        } else {
            Err(parser.error())
        }
    }

    /// Returns a member of an object, or `Null` when there is none.
    pub fn get(&self, key: &str) -> &Json {
        const NULL: &Json = &Json::Null;
        match self {
            Json::Object(members) => members
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map_or(NULL, |(_, value)| value),
            _ => NULL,
        }
    }

    /// Adds or replaces a member of an object.
    ///
    /// # Panics
    ///
    /// Panics when the value is not an object.
    pub fn set(&mut self, key: &str, value: impl Into<Json>) {
        let Json::Object(members) = self else {
            panic!("only objects have members");
        };
        let value = value.into();
        match members.iter_mut().find(|(name, _)| name == key) {
            Some(member) => member.1 = value,
            None => members.push((key.into(), value)),
        }
    }

    /// Reports whether the value is `null` or missing.
    pub fn is_null(&self) -> bool {
        *self == Json::Null
    }

    /// Returns the string, if the value is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }

    /// Returns the number, if the value is one.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Number(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns the number when it is a whole one that fits.
    pub fn as_i64(&self) -> Option<i64> {
        self.as_f64()
            .filter(|value| value.fract() == 0.0 && value.abs() < 9.1e18)
            .map(|value| value as i64)
    }

    /// Returns the truth value, if the value is one.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns the elements of an array, or nothing for other values.
    pub fn items(&self) -> &[Json] {
        match self {
            Json::Array(items) => items,
            _ => &[],
        }
    }

    /// Returns the members of an object, or nothing for other values.
    pub fn members(&self) -> &[(String, Json)] {
        match self {
            Json::Object(members) => members,
            _ => &[],
        }
    }
}

/// Builds an object from `"key": value` pairs.
#[macro_export]
macro_rules! object {
    ($($key:literal : $value:expr),* $(,)?) => {
        $crate::Json::Object(vec![$(($key.into(), $crate::Json::from($value))),*])
    };
}

impl From<bool> for Json {
    fn from(value: bool) -> Self {
        Json::Bool(value)
    }
}

impl From<&str> for Json {
    fn from(value: &str) -> Self {
        Json::String(value.into())
    }
}

impl From<String> for Json {
    fn from(value: String) -> Self {
        Json::String(value)
    }
}

/// Implements conversion from number types that `f64` represents well enough.
macro_rules! from_number {
    ($($type:ty)*) => {
        $(impl From<$type> for Json {
            fn from(value: $type) -> Self {
                Json::Number(value as f64)
            }
        })*
    };
}

from_number!(f64 f32 i32 u32 i64 u64 usize u16 u8);

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(value: Option<T>) -> Self {
        value.map_or(Json::Null, Into::into)
    }
}

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(value: Vec<T>) -> Self {
        Json::Array(value.into_iter().map(Into::into).collect())
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(value) => write!(f, "{value}"),
            Json::Number(value) if value.is_finite() => write!(f, "{value}"),
            Json::Number(_) => f.write_str("null"),
            Json::String(value) => write_string(f, value),
            Json::Array(items) => {
                f.write_char('[')?;
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        f.write_char(',')?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_char(']')
            }
            Json::Object(members) => {
                f.write_char('{')?;
                for (index, (key, value)) in members.iter().enumerate() {
                    if index > 0 {
                        f.write_char(',')?;
                    }
                    write_string(f, key)?;
                    write!(f, ":{value}")?;
                }
                f.write_char('}')
            }
        }
    }
}

/// Writes `value` in quotes with the necessary escapes.
///
/// # Errors
///
/// Fails when `out` does.
pub fn write_string(out: &mut impl Write, value: &str) -> fmt::Result {
    out.write_char('"')?;
    let mut done = 0;
    for (at, byte) in value.bytes().enumerate() {
        if byte >= 0x20 && byte != b'"' && byte != b'\\' {
            continue;
        }
        out.write_str(&value[done..at])?;
        done = at + 1;
        match byte {
            b'"' => out.write_str("\\\"")?,
            b'\\' => out.write_str("\\\\")?,
            b'\n' => out.write_str("\\n")?,
            b'\r' => out.write_str("\\r")?,
            b'\t' => out.write_str("\\t")?,
            _ => write!(out, "\\u{byte:04x}")?,
        }
    }
    out.write_str(&value[done..])?;
    out.write_char('"')
}

/// A position in a JSON text.
struct Parser<'a> {
    /// The whole text.
    text: &'a str,
    /// Offset of the next byte.
    at: usize,
}

impl Parser<'_> {
    /// Returns an error at the current position.
    fn error(&self) -> ParseError {
        ParseError { at: self.at }
    }

    /// Returns the next byte without taking it.
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Skips white space.
    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// Takes `word` or fails.
    fn expect(&mut self, word: &str) -> Result<(), ParseError> {
        if self.text.as_bytes()[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(())
        } else {
            Err(self.error())
        }
    }

    /// Parses any value after optional white space.
    fn value(&mut self, depth: usize) -> Result<Json, ParseError> {
        self.space();
        if depth > MAX_DEPTH {
            return Err(self.error());
        }
        match self.peek() {
            Some(b'n') => self.expect("null").map(|()| Json::Null),
            Some(b't') => self.expect("true").map(|()| Json::Bool(true)),
            Some(b'f') => self.expect("false").map(|()| Json::Bool(false)),
            Some(b'"') => self.string().map(Json::String),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.error()),
        }
    }

    /// Parses an array.
    fn array(&mut self, depth: usize) -> Result<Json, ParseError> {
        self.at += 1;
        let mut items = Vec::new();
        self.space();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.space();
            match self.peek() {
                Some(b',') => self.at += 1,
                _ => {
                    self.expect("]")?;
                    return Ok(Json::Array(items));
                }
            }
        }
    }

    /// Parses an object.
    fn object(&mut self, depth: usize) -> Result<Json, ParseError> {
        self.at += 1;
        let mut members = Vec::new();
        self.space();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Json::Object(members));
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(self.error());
            }
            let key = self.string()?;
            self.space();
            self.expect(":")?;
            members.push((key, self.value(depth + 1)?));
            self.space();
            match self.peek() {
                Some(b',') => self.at += 1,
                _ => {
                    self.expect("}")?;
                    return Ok(Json::Object(members));
                }
            }
        }
    }

    /// Takes a run of digits and fails when there is none.
    fn digits(&mut self) -> Result<(), ParseError> {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        if self.at == start {
            Err(self.error())
        } else {
            Ok(())
        }
    }

    /// Parses a number.
    fn number(&mut self) -> Result<Json, ParseError> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        if self.peek() == Some(b'0') {
            self.at += 1;
        } else {
            self.digits()?;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            self.digits()?;
        }
        self.text[start..self.at]
            .parse()
            .map(Json::Number)
            .map_err(|_| self.error())
    }

    /// Parses four hexadecimal digits.
    fn hex(&mut self) -> Result<u32, ParseError> {
        let digits = self
            .text
            .as_bytes()
            .get(self.at..self.at + 4)
            .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
            .ok_or(self.error())?;
        self.at += 4;
        Ok(digits.iter().fold(0, |code, digit| {
            code * 16 + (*digit as char).to_digit(16).unwrap_or(0)
        }))
    }

    /// Parses the rest of a `\u` escape. Lone surrogates become U+FFFD.
    fn unicode(&mut self) -> Result<char, ParseError> {
        let first = self.hex()?;
        if (0xd800..0xdc00).contains(&first) && self.text.as_bytes()[self.at..].starts_with(b"\\u")
        {
            let back = self.at;
            self.at += 2;
            let second = self.hex()?;
            if (0xdc00..0xe000).contains(&second) {
                let code = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                return Ok(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            self.at = back;
        }
        Ok(char::from_u32(first).unwrap_or(char::REPLACEMENT_CHARACTER))
    }

    /// Parses a string.
    fn string(&mut self) -> Result<String, ParseError> {
        self.at += 1;
        let mut out = String::new();
        let mut start = self.at;
        loop {
            match self.peek() {
                Some(b'"') => {
                    out.push_str(&self.text[start..self.at]);
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    out.push_str(&self.text[start..self.at]);
                    self.at += 1;
                    let escape = self.peek().ok_or(self.error())?;
                    self.at += 1;
                    out.push(match escape {
                        b'"' | b'\\' | b'/' => escape as char,
                        b'b' => '\x08',
                        b'f' => '\x0c',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode()?,
                        _ => return Err(self.error()),
                    });
                    start = self.at;
                }
                Some(0x20..) => self.at += 1,
                _ => return Err(self.error()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_survive_a_round_trip() {
        let text = r#"{"a":[1,-2.5,1e+21,true,null],"b":{"c":"q\"\\\n\u0001é"}}"#;
        let value = Json::parse(text).unwrap();
        assert_eq!(value.get("a").items()[1].as_f64(), Some(-2.5));
        assert_eq!(Json::parse(&value.to_string()).unwrap(), value);
    }

    #[test]
    fn surrogates_are_joined_or_replaced() {
        let value = Json::parse(r#""\ud83d\ude00 \ud83d\u0041""#).unwrap();
        assert_eq!(value.as_str(), Some("😀 \u{fffd}A"));
    }

    #[test]
    fn mistakes_are_refused() {
        for text in [
            "", "01", "[1,]", "{a:1}", "\"\n\"", "1 2", "\"\\x\"", "-", "[", "nul",
        ] {
            assert!(Json::parse(text).is_err(), "{text}");
        }
        assert!(Json::parse(&"[".repeat(100_000)).is_err());
    }

    #[test]
    fn objects_are_built_and_changed() {
        let mut value = object! {"id": 7, "ok": true, "none": None::<i32>};
        value.set("id", "eight");
        assert_eq!(value.to_string(), r#"{"id":"eight","ok":true,"none":null}"#);
    }
}
