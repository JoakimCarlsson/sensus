//! Splitting style sheets into tokens, CSS Syntax Level 3.

use std::borrow::Cow;

/// A token.
#[derive(Clone, Debug, PartialEq)]
pub enum Token<'a> {
    /// A name.
    Ident(Cow<'a, str>),
    /// A name followed by `(`.
    Function(Cow<'a, str>),
    /// `@` and a name.
    AtKeyword(Cow<'a, str>),
    /// `#` and a name, and whether that could be an identifier.
    Hash(Cow<'a, str>, bool),
    /// A string without its quotes.
    String(Cow<'a, str>),
    /// A string that ends with its line.
    BadString,
    /// An address in `url()` without quotes.
    Url(Cow<'a, str>),
    /// A broken address.
    BadUrl,
    /// A number, and whether it was written as an integer.
    Number(f64, bool),
    /// A number with `%`.
    Percentage(f64),
    /// A number with a unit, and whether it was written as an integer.
    Dimension(f64, bool, Cow<'a, str>),
    /// Spaces, tabs and line ends.
    Whitespace,
    /// `<!--`
    CommentOpen,
    /// `-->`
    CommentClose,
    /// `:`
    Colon,
    /// `;`
    Semicolon,
    /// `,`
    Comma,
    /// `(`
    ParenOpen,
    /// `)`
    ParenClose,
    /// `[`
    SquareOpen,
    /// `]`
    SquareClose,
    /// `{`
    CurlyOpen,
    /// `}`
    CurlyClose,
    /// Any other character.
    Delim(char),
}

/// Splits text into tokens.
#[derive(Clone)]
pub struct Tokenizer<'a> {
    /// The text.
    text: &'a str,
    /// Offset of the next byte.
    at: usize,
}

/// Replaces the characters that the standard replaces before splitting.
pub fn preprocess(text: &str) -> Cow<'_, str> {
    if !text.bytes().any(|byte| matches!(byte, b'\r' | 0x0c | 0)) {
        return Cow::Borrowed(text);
    }
    let text = text.replace("\r\n", "\n");
    Cow::Owned(text.replace(['\r', '\x0c'], "\n").replace('\0', "\u{fffd}"))
}

/// Reports whether a byte can start a name.
fn starts_name(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

/// Reports whether a byte can be part of a name.
fn is_name(byte: u8) -> bool {
    starts_name(byte) || byte.is_ascii_digit() || byte == b'-'
}

/// Reports whether a byte is a space, tab or line end.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

impl<'a> Tokenizer<'a> {
    /// Starts at the beginning of preprocessed text.
    pub fn new(text: &'a str) -> Self {
        Tokenizer { text, at: 0 }
    }

    /// Returns the offset of the next token.
    pub fn position(&self) -> usize {
        self.at
    }

    /// Returns the byte `ahead` of the next one, 0 after the end.
    fn byte(&self, ahead: usize) -> u8 {
        self.text
            .as_bytes()
            .get(self.at + ahead)
            .copied()
            .unwrap_or(0)
    }

    /// Reports whether the text goes on `ahead` of the next byte.
    fn has(&self, ahead: usize) -> bool {
        self.at + ahead < self.text.len()
    }

    /// Reports whether an escape starts `ahead` of the next byte.
    fn escape_at(&self, ahead: usize) -> bool {
        self.byte(ahead) == b'\\' && self.byte(ahead + 1) != b'\n' && self.has(ahead + 1)
    }

    /// Reports whether a name starts here.
    fn name_ahead(&self) -> bool {
        match self.byte(0) {
            b'-' => self.byte(1) == b'-' || starts_name(self.byte(1)) || self.escape_at(1),
            b'\\' => self.escape_at(0),
            byte => starts_name(byte),
        }
    }

    /// Reports whether a number starts here.
    fn number_ahead(&self) -> bool {
        let digit = |ahead| self.byte(ahead).is_ascii_digit();
        match self.byte(0) {
            b'+' | b'-' => digit(1) || (self.byte(1) == b'.' && digit(2)),
            b'.' => digit(1),
            _ => digit(0),
        }
    }

    /// Skips spaces.
    fn skip_space(&mut self) {
        while is_space(self.byte(0)) {
            self.at += 1;
        }
    }

    /// Takes the character after a backslash.
    fn escape(&mut self) -> char {
        let start = self.at;
        while self.at - start < 6 && self.byte(0).is_ascii_hexdigit() {
            self.at += 1;
        }
        if self.at > start {
            let code = u32::from_str_radix(&self.text[start..self.at], 16).unwrap_or(0);
            if is_space(self.byte(0)) {
                self.at += 1;
            }
            return char::from_u32(code)
                .filter(|c| *c != '\0')
                .unwrap_or('\u{fffd}');
        }
        match self.text[self.at..].chars().next() {
            Some(c) => {
                self.at += c.len_utf8();
                c
            }
            None => '\u{fffd}',
        }
    }

    /// Takes a name.
    fn name(&mut self) -> Cow<'a, str> {
        let start = self.at;
        while is_name(self.byte(0)) {
            self.at += 1;
        }
        if !self.escape_at(0) {
            return Cow::Borrowed(&self.text[start..self.at]);
        }
        let mut out = self.text[start..self.at].to_owned();
        loop {
            let start = self.at;
            while is_name(self.byte(0)) {
                self.at += 1;
            }
            out.push_str(&self.text[start..self.at]);
            if !self.escape_at(0) {
                return Cow::Owned(out);
            }
            self.at += 1;
            out.push(self.escape());
        }
    }

    /// Takes a number, percentage or dimension.
    fn number(&mut self) -> Token<'a> {
        let start = self.at;
        let digits = |this: &mut Self| {
            while this.byte(0).is_ascii_digit() {
                this.at += 1;
            }
        };
        if matches!(self.byte(0), b'+' | b'-') {
            self.at += 1;
        }
        digits(self);
        let mut integer = true;
        if self.byte(0) == b'.' && self.byte(1).is_ascii_digit() {
            integer = false;
            self.at += 1;
            digits(self);
        }
        if matches!(self.byte(0), b'e' | b'E') {
            let sign = usize::from(matches!(self.byte(1), b'+' | b'-'));
            if self.byte(1 + sign).is_ascii_digit() {
                integer = false;
                self.at += 1 + sign;
                digits(self);
            }
        }
        let value = self.text[start..self.at].parse().unwrap_or(0.0);
        if self.byte(0) == b'%' {
            self.at += 1;
            Token::Percentage(value)
        } else if self.name_ahead() {
            Token::Dimension(value, integer, self.name())
        } else {
            Token::Number(value, integer)
        }
    }

    /// Takes a string after its opening quote.
    fn string(&mut self, quote: u8) -> Token<'a> {
        let mut start = self.at;
        let mut out = String::new();
        loop {
            let byte = self.byte(0);
            if byte == quote || !self.has(0) {
                let rest = &self.text[start..self.at];
                self.at += usize::from(self.has(0));
                return Token::String(if out.is_empty() {
                    Cow::Borrowed(rest)
                } else {
                    Cow::Owned(out + rest)
                });
            }
            match byte {
                b'\n' => return Token::BadString,
                b'\\' => {
                    out.push_str(&self.text[start..self.at]);
                    self.at += 1;
                    if self.byte(0) == b'\n' {
                        self.at += 1;
                    } else if self.has(0) {
                        let c = self.escape();
                        out.push(c);
                    }
                    start = self.at;
                }
                _ => self.at += 1,
            }
        }
    }

    /// Takes what follows `url(` unless a quote does.
    fn url(&mut self) -> Token<'a> {
        self.skip_space();
        let mut start = self.at;
        let mut out = String::new();
        loop {
            match self.byte(0) {
                byte if byte == b')' || is_space(byte) || !self.has(0) => {
                    let rest = &self.text[start..self.at];
                    self.skip_space();
                    if self.has(0) && self.byte(0) != b')' {
                        return self.bad_url();
                    }
                    self.at += usize::from(self.has(0));
                    return Token::Url(if out.is_empty() {
                        Cow::Borrowed(rest)
                    } else {
                        Cow::Owned(out + rest)
                    });
                }
                b'\\' if self.escape_at(0) => {
                    out.push_str(&self.text[start..self.at]);
                    self.at += 1;
                    out.push(self.escape());
                    start = self.at;
                }
                b'"' | b'\'' | b'(' | b'\\' | 0..=8 | 11 | 14..=31 | 127 => return self.bad_url(),
                _ => self.at += 1,
            }
        }
    }

    /// Skips the rest of a broken address.
    fn bad_url(&mut self) -> Token<'a> {
        while self.has(0) && self.byte(0) != b')' {
            if self.escape_at(0) {
                self.at += 1;
                self.escape();
            } else {
                self.at += 1;
            }
        }
        self.at += usize::from(self.has(0));
        Token::BadUrl
    }

    /// Takes a name and what it introduces.
    fn ident(&mut self) -> Token<'a> {
        let name = self.name();
        if self.byte(0) != b'(' {
            return Token::Ident(name);
        }
        self.at += 1;
        if name.eq_ignore_ascii_case("url") {
            let mut ahead = 0;
            while is_space(self.byte(ahead)) {
                ahead += 1;
            }
            if !matches!(self.byte(ahead), b'"' | b'\'') {
                return self.url();
            }
        }
        Token::Function(name)
    }
}

impl<'a> Iterator for Tokenizer<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        while self.byte(0) == b'/' && self.byte(1) == b'*' {
            let rest = &self.text[self.at + 2..];
            self.at = rest
                .find("*/")
                .map_or(self.text.len(), |end| self.at + end + 4);
        }
        if !self.has(0) {
            return None;
        }
        let byte = self.byte(0);
        if is_space(byte) {
            self.skip_space();
            return Some(Token::Whitespace);
        }
        if self.number_ahead() {
            return Some(self.number());
        }
        let rest = &self.text[self.at..];
        if rest.starts_with("-->") {
            self.at += 3;
            return Some(Token::CommentClose);
        }
        if self.name_ahead() {
            return Some(self.ident());
        }
        if rest.starts_with("<!--") {
            self.at += 4;
            return Some(Token::CommentOpen);
        }
        let c = rest.chars().next()?;
        self.at += c.len_utf8();
        Some(match c {
            '"' | '\'' => self.string(byte),
            '#' if is_name(self.byte(0)) || self.escape_at(0) => {
                let is_id = self.name_ahead();
                Token::Hash(self.name(), is_id)
            }
            '@' if self.name_ahead() => Token::AtKeyword(self.name()),
            ':' => Token::Colon,
            ';' => Token::Semicolon,
            ',' => Token::Comma,
            '(' => Token::ParenOpen,
            ')' => Token::ParenClose,
            '[' => Token::SquareOpen,
            ']' => Token::SquareClose,
            '{' => Token::CurlyOpen,
            '}' => Token::CurlyClose,
            other => Token::Delim(other),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Token, Tokenizer, preprocess};

    /// Splits text into tokens.
    fn tokens(text: &str) -> Vec<Token<'_>> {
        Tokenizer::new(text).collect()
    }

    #[test]
    fn numbers_and_names_are_told_apart() {
        assert_eq!(
            tokens("-1.5e3px +.5% 1e -x --y -->"),
            [
                Token::Dimension(-1500.0, false, "px".into()),
                Token::Whitespace,
                Token::Percentage(0.5),
                Token::Whitespace,
                Token::Dimension(1.0, true, "e".into()),
                Token::Whitespace,
                Token::Ident("-x".into()),
                Token::Whitespace,
                Token::Ident("--y".into()),
                Token::Whitespace,
                Token::CommentClose,
            ]
        );
    }

    #[test]
    fn escapes_strings_and_addresses() {
        assert_eq!(tokens(r"\31 a\:b"), [Token::Ident("1a:b".into())]);
        assert_eq!(tokens("'a\\\nb\\'c'"), [Token::String("ab'c".into())]);
        assert_eq!(tokens("url( a/b )"), [Token::Url("a/b".into())]);
        assert_eq!(tokens("url(a b)c")[0], Token::BadUrl);
        assert_eq!(tokens("url( 'a')")[0], Token::Function("url".into()));
        assert_eq!(
            tokens("#1a#a/*x*/")[..],
            [
                Token::Hash("1a".into(), false),
                Token::Hash("a".into(), true),
            ]
        );
        assert_eq!(preprocess("a\r\nb\0"), "a\nb\u{fffd}");
    }
}
