//! Splitting scripts into tokens.

use super::names::{Name, Names, decode_code_point, known, push_code_point};

/// Lists the kinds of tokens; keywords have their text.
macro_rules! tokens {
    ($($punctuator:ident)* ; $($keyword:ident $text:literal)*) => {
        /// The kind of a token.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[allow(missing_docs)]
        pub enum Kind {
            /// The end of the source.
            End,
            /// A name that is not reserved.
            Ident,
            /// `#` and a name.
            Private,
            /// A number.
            Number,
            /// A number with `n`.
            BigInt,
            /// A string.
            String,
            /// A template or its part up to the next `${`.
            Template,
            $($punctuator,)*
            $($keyword,)*
        }

        /// Returns the kind of a reserved word.
        fn keyword(text: &[u8]) -> Option<Kind> {
            if !(2..=10).contains(&text.len()) || !text[0].is_ascii_lowercase() {
                return None;
            }
            $(if text == $text.as_bytes() {
                return Some(Kind::$keyword);
            })*
            None
        }

        impl Kind {
            /// Reports whether the token is a reserved word.
            pub fn is_keyword(self) -> bool {
                matches!(self, $(Kind::$keyword)|*)
            }
        }
    };
}

tokens! {
    BraceOpen BraceClose ParenOpen ParenClose SquareOpen SquareClose
    Dot Ellipsis Semicolon Comma Less Greater LessEqual GreaterEqual
    Equal NotEqual StrictEqual StrictNotEqual Plus Minus Star Slash Percent StarStar
    PlusPlus MinusMinus ShiftLeft ShiftRight ShiftRightUnsigned And Or Xor Not Tilde
    AndAnd OrOr QuestionQuestion Question OptionalDot Colon Assign
    PlusAssign MinusAssign StarAssign SlashAssign PercentAssign StarStarAssign
    ShiftLeftAssign ShiftRightAssign ShiftRightUnsignedAssign AndAssign OrAssign XorAssign
    AndAndAssign OrOrAssign QuestionQuestionAssign Arrow At ;
    Break "break" Case "case" Catch "catch" Class "class" Const "const" Continue "continue"
    Debugger "debugger" Default "default" Delete "delete" Do "do" Else "else" Enum "enum"
    Export "export" Extends "extends" False "false" Finally "finally" For "for"
    Function "function" If "if" Import "import" In "in" Instanceof "instanceof" New "new"
    Null "null" Return "return" Super "super" Switch "switch" This "this" Throw "throw"
    True "true" Try "try" Typeof "typeof" Var "var" Void "void" While "while" With "with"
}

/// A token.
#[derive(Clone, Copy, Debug)]
pub struct Token {
    /// What it is.
    pub kind: Kind,
    /// Offset of its first byte.
    pub start: u32,
    /// Offset after its last byte.
    pub end: u32,
    /// The name, text of a string, digits of a big integer or, for a template,
    /// the text as written.
    pub name: Name,
    /// The value of a number.
    pub number: f64,
    /// Whether a line ended before it.
    pub after_line: bool,
    /// Whether it has escapes: in a name any, in a string or number those that
    /// strict mode forbids.
    pub escaped: bool,
    /// The text of a template with escapes replaced, if all are valid.
    pub cooked: Option<Name>,
    /// Whether a template ends here instead of going on with an expression.
    pub is_tail: bool,
}

/// A message and the offset it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    /// The message.
    pub message: String,
    /// The offset in the source.
    pub at: u32,
}

/// The result of reading something.
pub type Result<T> = std::result::Result<T, SyntaxError>;

/// Splits source text into tokens.
pub struct Lexer<'a> {
    /// The source as WTF-8.
    pub source: &'a [u8],
    /// Offset of the next byte.
    pub at: usize,
    /// Whether HTML comments are allowed, as they are in scripts.
    pub html_comments: bool,
}

/// Creates an error.
pub fn error<T>(at: usize, message: impl Into<String>) -> Result<T> {
    Err(SyntaxError {
        message: message.into(),
        at: at as u32,
    })
}

/// Reports whether a byte can start a name without escapes.
#[inline(always)]
fn starts_name(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

/// Reports whether a byte can be part of a name without escapes.
#[inline(always)]
fn is_name(byte: u8) -> bool {
    starts_name(byte) || byte.is_ascii_digit()
}

/// Reports whether a code point is white space other than a line end.
fn is_space(c: u32) -> bool {
    matches!(
        c,
        0x09 | 0x0b | 0x0c | 0x20 | 0xa0 | 0x1680 | 0x2000
            ..=0x200a | 0x202f | 0x205f | 0x3000 | 0xfeff
    )
}

/// Reports whether a code point ends a line.
fn is_line_end(c: u32) -> bool {
    matches!(c, 10 | 13 | 0x2028 | 0x2029)
}

impl<'a> Lexer<'a> {
    /// Returns the byte `ahead` of the next one, 0 after the end.
    #[inline(always)]
    fn byte(&self, ahead: usize) -> u8 {
        self.source.get(self.at + ahead).copied().unwrap_or(0)
    }

    /// Takes a byte if it is the given one.
    #[inline(always)]
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.byte(0) == byte;
        self.at += usize::from(found);
        found
    }

    /// Returns the next code point with its length.
    fn code_point(&self) -> Option<(u32, usize)> {
        decode_code_point(&self.source[self.at.min(self.source.len())..])
    }

    /// Skips to the end of the line.
    fn skip_line(&mut self) {
        while let Some(byte) = self.source.get(self.at) {
            if matches!(byte, b'\n' | b'\r')
                || (*byte == 0xe2 && self.code_point().is_some_and(|(c, _)| is_line_end(c)))
            {
                return;
            }
            self.at += 1;
        }
    }

    /// Skips white space and comments. Returns whether a line ended.
    fn skip_space(&mut self) -> Result<bool> {
        let mut line = self.at == 0;
        let mut ended = false;
        loop {
            match self.byte(0) {
                b' ' | b'\t' => self.at += 1,
                b'\n' | b'\r' => {
                    self.at += 1;
                    line = true;
                    ended = true;
                }
                b'/' if self.byte(1) == b'/' => self.skip_line(),
                b'/' if self.byte(1) == b'*' => {
                    let start = self.at;
                    self.at += 2;
                    loop {
                        match self.source.get(self.at) {
                            None => return error(start, "Invalid or unexpected token"),
                            Some(b'*') if self.byte(1) == b'/' => break,
                            Some(b'\n' | b'\r') => {
                                line = true;
                                ended = true;
                            }
                            Some(0xe2)
                                if self.code_point().is_some_and(|(c, _)| is_line_end(c)) =>
                            {
                                line = true;
                                ended = true;
                            }
                            _ => {}
                        }
                        self.at += 1;
                    }
                    self.at += 2;
                }
                b'<' if self.html_comments && self.source[self.at..].starts_with(b"<!--") => {
                    self.skip_line();
                }
                b'-' if self.html_comments
                    && line
                    && self.source[self.at..].starts_with(b"-->") =>
                {
                    self.skip_line();
                }
                0x0b | 0x0c | 0x80.. => {
                    let Some((c, length)) = self.code_point() else {
                        return Ok(ended);
                    };
                    if is_line_end(c) {
                        line = true;
                        ended = true;
                    } else if !is_space(c) {
                        return Ok(ended);
                    }
                    self.at += length;
                }
                _ => return Ok(ended),
            }
        }
    }

    /// Reads the next token.
    ///
    /// # Errors
    ///
    /// Fails when no token starts here.
    pub fn next(&mut self, names: &mut Names<'a>) -> Result<Token> {
        let after_line = self.skip_space()?;
        let start = self.at;
        let mut token = Token {
            kind: Kind::End,
            start: start as u32,
            end: 0,
            name: known::EMPTY,
            number: 0.0,
            after_line,
            escaped: false,
            cooked: None,
            is_tail: false,
        };
        if let Some(byte) = self.source.get(start) {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | b'\\' | 0x80.. => {
                    self.name(&mut token, names)?;
                }
                b'0'..=b'9' => self.number(&mut token, names)?,
                b'.' if self.byte(1).is_ascii_digit() => self.number(&mut token, names)?,
                b'"' | b'\'' => self.string(*byte, &mut token, names)?,
                b'`' => {
                    self.at += 1;
                    self.template(&mut token, names)?;
                }
                b'#' => {
                    self.at += 1;
                    if self.byte(0) == b'!' && start == 0 {
                        self.skip_line();
                        return self.next(names);
                    }
                    self.name(&mut token, names)?;
                    token.kind = Kind::Private;
                    let text = [b"#", names.text(token.name)].concat();
                    token.name = names.copy(&text);
                }
                _ => token.kind = self.punctuator(*byte)?,
            }
        }
        token.end = self.at as u32;
        Ok(token)
    }

    /// Reads an operator or bracket.
    fn punctuator(&mut self, byte: u8) -> Result<Kind> {
        self.at += 1;
        let mut or = |options: &[(u8, Kind)], other: Kind| {
            let found = options.iter().find(|(byte, _)| self.byte(0) == *byte);
            self.at += usize::from(found.is_some());
            found.map_or(other, |(_, kind)| *kind)
        };
        Ok(match byte {
            b'{' => Kind::BraceOpen,
            b'}' => Kind::BraceClose,
            b'(' => Kind::ParenOpen,
            b')' => Kind::ParenClose,
            b'[' => Kind::SquareOpen,
            b']' => Kind::SquareClose,
            b';' => Kind::Semicolon,
            b',' => Kind::Comma,
            b':' => Kind::Colon,
            b'~' => Kind::Tilde,
            b'@' => Kind::At,
            b'.' => {
                if self.byte(0) == b'.' && self.byte(1) == b'.' {
                    self.at += 2;
                    Kind::Ellipsis
                } else {
                    Kind::Dot
                }
            }
            b'<' => match or(
                &[(b'<', Kind::ShiftLeft), (b'=', Kind::LessEqual)],
                Kind::Less,
            ) {
                Kind::ShiftLeft if self.eat(b'=') => Kind::ShiftLeftAssign,
                kind => kind,
            },
            b'>' => {
                if !self.eat(b'>') {
                    if self.eat(b'=') {
                        Kind::GreaterEqual
                    } else {
                        Kind::Greater
                    }
                } else if self.eat(b'>') {
                    if self.eat(b'=') {
                        Kind::ShiftRightUnsignedAssign
                    } else {
                        Kind::ShiftRightUnsigned
                    }
                } else if self.eat(b'=') {
                    Kind::ShiftRightAssign
                } else {
                    Kind::ShiftRight
                }
            }
            b'=' => match or(&[(b'=', Kind::Equal), (b'>', Kind::Arrow)], Kind::Assign) {
                Kind::Equal if self.eat(b'=') => Kind::StrictEqual,
                kind => kind,
            },
            b'!' => match or(&[(b'=', Kind::NotEqual)], Kind::Not) {
                Kind::NotEqual if self.eat(b'=') => Kind::StrictNotEqual,
                kind => kind,
            },
            b'+' => or(
                &[(b'+', Kind::PlusPlus), (b'=', Kind::PlusAssign)],
                Kind::Plus,
            ),
            b'-' => or(
                &[(b'-', Kind::MinusMinus), (b'=', Kind::MinusAssign)],
                Kind::Minus,
            ),
            b'*' => match or(
                &[(b'*', Kind::StarStar), (b'=', Kind::StarAssign)],
                Kind::Star,
            ) {
                Kind::StarStar if self.eat(b'=') => Kind::StarStarAssign,
                kind => kind,
            },
            b'/' => or(&[(b'=', Kind::SlashAssign)], Kind::Slash),
            b'%' => or(&[(b'=', Kind::PercentAssign)], Kind::Percent),
            b'&' => match or(&[(b'&', Kind::AndAnd), (b'=', Kind::AndAssign)], Kind::And) {
                Kind::AndAnd if self.eat(b'=') => Kind::AndAndAssign,
                kind => kind,
            },
            b'|' => match or(&[(b'|', Kind::OrOr), (b'=', Kind::OrAssign)], Kind::Or) {
                Kind::OrOr if self.eat(b'=') => Kind::OrOrAssign,
                kind => kind,
            },
            b'^' => or(&[(b'=', Kind::XorAssign)], Kind::Xor),
            b'?' => {
                if self.byte(0) == b'.' && !self.byte(1).is_ascii_digit() {
                    self.at += 1;
                    Kind::OptionalDot
                } else if self.eat(b'?') {
                    if self.eat(b'=') {
                        Kind::QuestionQuestionAssign
                    } else {
                        Kind::QuestionQuestion
                    }
                } else {
                    Kind::Question
                }
            }
            _ => return error(self.at - 1, "Invalid or unexpected token"),
        })
    }

    /// Reads a name or reserved word.
    #[inline]
    fn name(&mut self, token: &mut Token, names: &mut Names<'a>) -> Result<()> {
        let start = self.at;
        if starts_name(self.byte(0)) {
            self.at += 1;
            while is_name(self.byte(0)) {
                self.at += 1;
            }
            if self.byte(0) != b'\\' && self.byte(0) < 0x80 {
                let text = &self.source[start..self.at];
                token.kind = keyword(text).unwrap_or(Kind::Ident);
                token.name = names.add(text);
                return Ok(());
            }
        }
        self.at = start;
        self.unusual_name(token, names)
    }

    /// Reads a name with escapes or letters outside of ASCII.
    #[cold]
    fn unusual_name(&mut self, token: &mut Token, names: &mut Names<'a>) -> Result<()> {
        let mut text = Vec::new();
        loop {
            let at = self.at;
            let Some((mut c, length)) = self.code_point() else {
                break;
            };
            self.at += length;
            let escaped = c == u32::from('\\');
            if escaped {
                if !self.eat(b'u') {
                    return error(at, "Invalid Unicode escape sequence");
                }
                c = self.unicode_escape()?;
                token.escaped = true;
            }
            let fits = char::from_u32(c).is_some_and(|c| {
                matches!(c, '$' | '_')
                    || if text.is_empty() {
                        unicode::is_id_start(c)
                    } else {
                        unicode::is_id_continue(c) || matches!(c, '\u{200c}' | '\u{200d}')
                    }
            });
            if !fits {
                if escaped || text.is_empty() {
                    return error(at, "Invalid or unexpected token");
                }
                self.at = at;
                break;
            }
            push_code_point(&mut text, c);
        }
        if text.is_empty() {
            return error(self.at, "Invalid or unexpected token");
        }
        token.kind = keyword(&text).unwrap_or(Kind::Ident);
        token.name = names.copy(&text);
        Ok(())
    }

    /// Reads what follows `\u`.
    fn unicode_escape(&mut self) -> Result<u32> {
        let start = self.at;
        let bad = || error(start, "Invalid Unicode escape sequence");
        let digit = |byte: u8| char::from(byte).to_digit(16);
        if self.eat(b'{') {
            let mut value = 0;
            let mut count = 0;
            while let Some(next) = digit(self.byte(0)) {
                value = value * 16 + next;
                count += 1;
                self.at += 1;
                if value > 0x10ffff {
                    return error(start, "Undefined Unicode code-point");
                }
            }
            if count == 0 || !self.eat(b'}') {
                return bad();
            }
            return Ok(value);
        }
        let mut value = 0;
        for _ in 0..4 {
            let Some(next) = digit(self.byte(0)) else {
                return bad();
            };
            value = value * 16 + next;
            self.at += 1;
        }
        Ok(value)
    }

    /// Skips digits of a base with separators between them.
    fn digits(&mut self, base: u32) -> Result<()> {
        let mut separated = true;
        loop {
            let byte = self.byte(0);
            if char::from(byte).is_digit(base) {
                separated = false;
            } else if byte == b'_' {
                if separated {
                    return error(
                        self.at,
                        "Only one underscore is allowed as numeric separator",
                    );
                }
                separated = true;
            } else {
                break;
            }
            self.at += 1;
        }
        if separated {
            return error(
                self.at,
                "Numeric separators are not allowed at the end of numeric literals",
            );
        }
        Ok(())
    }

    /// Reads a number.
    fn number(&mut self, token: &mut Token, names: &mut Names<'a>) -> Result<()> {
        let start = self.at;
        token.kind = Kind::Number;
        let base = match (self.byte(0), self.byte(1)) {
            (b'0', b'x' | b'X') => 16,
            (b'0', b'o' | b'O') => 8,
            (b'0', b'b' | b'B') => 2,
            _ => 10,
        };
        if base != 10 {
            self.at += 2;
            if !char::from(self.byte(0)).is_digit(base) {
                return error(start, "Invalid or unexpected token");
            }
            self.digits(base)?;
            let digits = clean(&self.source[start + 2..self.at]);
            if self.eat(b'n') {
                token.kind = Kind::BigInt;
                let text = clean(&self.source[start..self.at - 1]);
                token.name = names.copy(text.as_bytes());
            } else {
                token.number = parse_digits(&digits, base);
            }
        } else if self.byte(0) == b'0' && self.byte(1).is_ascii_digit() {
            token.escaped = true;
            while self.byte(0).is_ascii_digit() {
                self.at += 1;
            }
            let digits = clean(&self.source[start..self.at]);
            if digits.bytes().all(|byte| byte < b'8') {
                token.number = parse_digits(&digits, 8);
            } else {
                self.fraction(start, token)?;
            }
        } else {
            if self.byte(0) == b'0' && self.byte(1) == b'_' {
                return error(
                    self.at + 1,
                    "Numeric separator can not be used after leading 0",
                );
            }
            if self.byte(0) != b'.' {
                self.digits(10)?;
            }
            if self.eat(b'n') {
                token.kind = Kind::BigInt;
                let text = clean(&self.source[start..self.at - 1]);
                token.name = names.copy(text.as_bytes());
            } else if self.byte(0) != b'.' && self.at - start < 10 && self.byte(0) | 32 != b'e' {
                let mut value = 0u32;
                for byte in &self.source[start..self.at] {
                    if *byte != b'_' {
                        value = value * 10 + u32::from(byte - b'0');
                    }
                }
                token.number = value.into();
            } else {
                self.fraction(start, token)?;
            }
        }
        let next = self.code_point().map_or(0, |(c, _)| c);
        let next = char::from_u32(next).unwrap_or('\0');
        if next == '\\'
            || next == '$'
            || next == '_'
            || unicode::is_id_start(next)
            || next.is_ascii_digit()
        {
            return error(self.at, "Invalid or unexpected token");
        }
        Ok(())
    }

    /// Reads the fraction and exponent of a decimal number that began at
    /// `start`.
    fn fraction(&mut self, start: usize, token: &mut Token) -> Result<()> {
        if self.eat(b'.') && (self.byte(0).is_ascii_digit() || self.byte(0) == b'_') {
            self.digits(10)?;
        }
        if self.byte(0) | 32 == b'e' {
            self.at += 1;
            if matches!(self.byte(0), b'+' | b'-') {
                self.at += 1;
            }
            if !self.byte(0).is_ascii_digit() {
                return error(self.at, "Invalid or unexpected token");
            }
            self.digits(10)?;
        }
        let digits = clean(&self.source[start..self.at]);
        token.number = digits.parse().unwrap_or(f64::NAN);
        Ok(())
    }

    /// Reads a string.
    fn string(&mut self, quote: u8, token: &mut Token, names: &mut Names<'a>) -> Result<()> {
        token.kind = Kind::String;
        self.at += 1;
        let start = self.at;
        let mut out: Option<Vec<u8>> = None;
        let mut copied = start;
        loop {
            let byte = self.byte(0);
            if byte == quote {
                break;
            }
            match byte {
                b'\\' => {
                    let out = out.get_or_insert_default();
                    out.extend_from_slice(&self.source[copied..self.at]);
                    self.at += 1;
                    self.escape(out, &mut token.escaped, false)?;
                    copied = self.at;
                }
                b'\n' | b'\r' => return error(self.at, "Invalid or unexpected token"),
                0 if self.at >= self.source.len() => {
                    return error(self.at, "Invalid or unexpected token");
                }
                _ => self.at += 1,
            }
        }
        let rest = &self.source[copied..self.at];
        token.name = match out {
            None => names.add(rest),
            Some(mut out) => {
                out.extend_from_slice(rest);
                names.copy(&out)
            }
        };
        self.at += 1;
        Ok(())
    }

    /// Reads what follows a backslash in a string or template.
    fn escape(&mut self, out: &mut Vec<u8>, old: &mut bool, in_template: bool) -> Result<()> {
        let at = self.at;
        let Some((c, length)) = self.code_point() else {
            return error(at, "Invalid or unexpected token");
        };
        self.at += length;
        let value = match char::from_u32(c).unwrap_or('\0') {
            'n' => 10,
            't' => 9,
            'r' => 13,
            'b' => 8,
            'v' => 11,
            'f' => 12,
            '\r' => {
                self.eat(b'\n');
                return Ok(());
            }
            '\n' | '\u{2028}' | '\u{2029}' => return Ok(()),
            'x' => {
                let digit = |byte: u8| char::from(byte).to_digit(16);
                let (Some(high), Some(low)) = (digit(self.byte(0)), digit(self.byte(1))) else {
                    return error(at, "Invalid hexadecimal escape sequence");
                };
                self.at += 2;
                high * 16 + low
            }
            'u' => self.unicode_escape()?,
            '0' if !self.byte(0).is_ascii_digit() => 0,
            '0'..='9' if in_template => {
                return error(
                    at,
                    "Octal escape sequences are not allowed in template strings",
                );
            }
            '0'..='7' => {
                *old = true;
                let most = if c <= 51 { 3 } else { 2 };
                let mut value = c - 48;
                let mut count = 1;
                while let digit @ b'0'..=b'7' = self.byte(0)
                    && count < most
                {
                    value = value * 8 + u32::from(digit - b'0');
                    count += 1;
                    self.at += 1;
                }
                value
            }
            '8' | '9' => {
                *old = true;
                c
            }
            _ => c,
        };
        push_code_point(out, value);
        Ok(())
    }

    /// Reads a template from after its backquote or closing brace up to the
    /// next expression or its end.
    ///
    /// # Errors
    ///
    /// Fails when the source ends first.
    pub fn template(&mut self, token: &mut Token, names: &mut Names<'a>) -> Result<()> {
        token.kind = Kind::Template;
        let mut cooked = Some(Vec::new());
        let mut raw = Vec::new();
        loop {
            let at = self.at;
            match self.source.get(at) {
                None => return error(at, "Unterminated template literal"),
                Some(b'`') => {
                    self.at += 1;
                    token.is_tail = true;
                    break;
                }
                Some(b'$') if self.byte(1) == b'{' => {
                    self.at += 2;
                    token.is_tail = false;
                    break;
                }
                Some(b'\\') => {
                    self.at += 1;
                    let mut text = cooked.take().unwrap_or_default();
                    let was_good = !text.is_empty() || token.cooked.is_none();
                    let result = self.escape(&mut text, &mut false, true);
                    if result.is_ok() && was_good && !token.escaped {
                        cooked = Some(text);
                    } else if self.at >= self.source.len() {
                        return error(at, "Unterminated template literal");
                    } else if result.is_err() {
                        token.escaped = true;
                        self.at = at + 2;
                        if self.source[at + 1] >= 0x80 {
                            self.at = at + 1;
                        }
                    }
                    let mut part = &self.source[at..self.at];
                    while let Some(end) = part.iter().position(|byte| *byte == b'\r') {
                        raw.extend_from_slice(&part[..end]);
                        raw.push(b'\n');
                        part = &part[end + 1..];
                        part = part.strip_prefix(b"\n").unwrap_or(part);
                    }
                    raw.extend_from_slice(part);
                }
                Some(b'\r') => {
                    self.at += 1;
                    self.eat(b'\n');
                    raw.push(b'\n');
                    if let Some(cooked) = &mut cooked {
                        cooked.push(b'\n');
                    }
                }
                Some(byte) => {
                    self.at += 1;
                    raw.push(*byte);
                    if let Some(cooked) = &mut cooked {
                        cooked.push(*byte);
                    }
                }
            }
        }
        token.name = names.copy(&raw);
        token.cooked = cooked.map(|text| names.copy(&text));
        token.end = self.at as u32;
        Ok(())
    }

    /// Reads a regular expression whose first slash is at `start`. Returns the
    /// pattern and flags.
    ///
    /// # Errors
    ///
    /// Fails when the line ends first.
    pub fn regex(&mut self, start: usize, names: &mut Names<'a>) -> Result<(Name, Name)> {
        self.at = start + 1;
        let mut in_class = false;
        loop {
            let Some((c, length)) = self.code_point() else {
                return error(start, "Invalid regular expression: missing /");
            };
            if is_line_end(c) {
                return error(start, "Invalid regular expression: missing /");
            }
            match char::from_u32(c) {
                Some('/') if !in_class => break,
                Some('[') => in_class = true,
                Some(']') => in_class = false,
                Some('\\') => {
                    self.at += 1;
                    match self.code_point() {
                        Some((c, length)) if !is_line_end(c) => self.at += length,
                        _ => return error(start, "Invalid regular expression: missing /"),
                    }
                    continue;
                }
                _ => {}
            }
            self.at += length;
        }
        let pattern = names.add(&self.source[start + 1..self.at]);
        self.at += 1;
        let flags = self.at;
        while is_name(self.byte(0)) {
            self.at += 1;
        }
        if self.byte(0) == b'\\' {
            return error(self.at, "Invalid regular expression flags");
        }
        Ok((pattern, names.add(&self.source[flags..self.at])))
    }
}

/// Removes separators from the digits of a number.
fn clean(digits: &[u8]) -> String {
    let digits = digits.iter().filter(|byte| **byte != b'_');
    digits.map(|byte| char::from(*byte)).collect()
}

/// Returns the value of digits in a base that is a power of two, rounded to the
/// nearest double.
pub fn parse_digits(digits: &str, base: u32) -> f64 {
    let bits = base.trailing_zeros();
    let (mut value, mut exponent, mut sticky) = (0u64, 0i32, false);
    for digit in digits.chars().filter_map(|c| c.to_digit(base)) {
        for shift in (0..bits).rev() {
            let bit = u64::from(digit >> shift & 1);
            if value >> 62 == 0 {
                value = value << 1 | bit;
            } else {
                exponent = exponent.saturating_add(1);
                sticky |= bit == 1;
            }
        }
    }
    (value | u64::from(sticky)) as f64 * 2f64.powi(exponent)
}

#[cfg(test)]
mod tests {
    use super::{Kind, Lexer, parse_digits};
    use crate::syntax::arena::Arena;
    use crate::syntax::names::Names;

    /// Returns the kinds of the tokens with their names.
    fn tokens(source: &str) -> Result<Vec<(Kind, String)>, String> {
        let arena = Arena::default();
        let mut names = Names::new(&arena);
        let mut lexer = Lexer {
            source: source.as_bytes(),
            at: 0,
            html_comments: true,
        };
        let mut out = Vec::new();
        loop {
            let token = lexer.next(&mut names).map_err(|error| error.message)?;
            if token.kind == Kind::End {
                return Ok(out);
            }
            let text = if token.kind == Kind::Number {
                token.number.to_string()
            } else {
                names.display(token.name)
            };
            out.push((token.kind, text));
        }
    }

    #[test]
    fn numbers_have_many_forms() {
        for (source, value) in [
            ("0x1F", "31"),
            ("0b101", "5"),
            ("017", "15"),
            ("089.5", "89.5"),
            ("1_000", "1000"),
            (".5e1", "5"),
            ("1.", "1"),
            ("12345678901234567890", "12345678901234567000"),
        ] {
            assert_eq!(
                tokens(source).unwrap(),
                [(Kind::Number, value.into())],
                "{source}"
            );
        }
        for source in ["1_", "1__0", "0_1", "1a", "0x", "1e", "08n"] {
            assert!(tokens(source).is_err(), "{source}");
        }
        assert_eq!(tokens("0xfn").unwrap(), [(Kind::BigInt, "0xf".into())]);
        assert_eq!(parse_digits("20000000000001", 16), 9_007_199_254_740_992.0);
        assert_eq!(parse_digits("20000000000003", 16), 9_007_199_254_740_996.0);
    }

    #[test]
    fn strings_names_and_comments() {
        let found =
            tokens("a\\u{62} /* x */ 'q\\x41\\\n\\101' // y\n<!-- z\n--> w\n if #p").unwrap();
        let wanted = [
            (Kind::Ident, "ab"),
            (Kind::String, "qAA"),
            (Kind::If, "if"),
            (Kind::Private, "#p"),
        ];
        assert_eq!(found, wanted.map(|(kind, text)| (kind, text.to_owned())));
        assert!(tokens("'a\n'").is_err());
        assert!(tokens("/* ").is_err());
    }

    #[test]
    fn operators_take_the_longest_form() {
        let kinds = |source: &str| {
            let found = tokens(source).unwrap().into_iter();
            found.map(|(kind, _)| kind).collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(">>>= ?.a ?.5 ... => **= ??="),
            [
                Kind::ShiftRightUnsignedAssign,
                Kind::OptionalDot,
                Kind::Ident,
                Kind::Question,
                Kind::Number,
                Kind::Ellipsis,
                Kind::Arrow,
                Kind::StarStarAssign,
                Kind::QuestionQuestionAssign
            ]
        );
    }
}
