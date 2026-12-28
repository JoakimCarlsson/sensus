//! Splits sources into tokens and carries out the directives of the
//! preprocessor.

use super::Features;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

/// How many tokens macros may turn a source into.
const MOST_TOKENS: usize = 1 << 21;

/// What is wrong with a name that is too long.
const TOO_LONG: &str = "token too long";

/// How deep calls of macros and brackets in conditions may nest.
const MOST_DEPTH: usize = 100;

/// What is wrong with a reserved word. It is not part of any grammar either,
/// so a second line says so.
pub(super) const IS_RESERVED: &str = "Illegal use of reserved word";

/// Why a shader is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Fault {
    /// The place: the number of the source and the line.
    place: Option<(i32, u32)>,
    /// The token at which it was found.
    token: String,
    /// What is wrong.
    reason: String,
}

impl Fault {
    /// Makes a fault at a token.
    pub fn new(place: (i32, u32), token: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            place: Some(place),
            token: token.into(),
            reason: reason.into(),
        }
    }

    /// Makes a fault of the shader as a whole.
    pub fn whole(reason: impl Into<String>) -> Self {
        Self {
            place: None,
            token: String::new(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.place {
            Some((file, line)) => {
                writeln!(
                    f,
                    "ERROR: {file}:{line}: '{}' : {}",
                    self.token, self.reason
                )?;
                if self.reason == IS_RESERVED {
                    writeln!(f, "ERROR: {file}:{line}: '{}' : syntax error", self.token)?;
                }
                Ok(())
            }
            None => writeln!(f, "ERROR: {}", self.reason),
        }
    }
}

/// A word of the language.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Token {
    /// A name or keyword.
    Name(Rc<str>),
    /// A whole number.
    Int(u32),
    /// A whole number that is written with `u`.
    Uint(u32),
    /// A fraction.
    Float(f32),
    /// An operator or bracket.
    Symbol(&'static str),
    /// Something that is no word, and what is wrong with it.
    Bad(Rc<str>, &'static str),
    /// The end of a line, for directives only.
    Line,
    /// The end of the source.
    End,
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) | Self::Bad(name, _) => f.write_str(name),
            Self::Int(value) => write!(f, "{value}"),
            Self::Uint(value) => write!(f, "{value}u"),
            Self::Float(value) => write!(f, "{value:?}"),
            Self::Symbol(symbol) => f.write_str(symbol),
            Self::Line | Self::End => f.write_str("end of file"),
        }
    }
}

/// A token and where it stands.
#[derive(Clone, Debug)]
pub(super) struct Lexeme {
    /// The token.
    pub token: Token,
    /// The number of the source and the line.
    pub place: (i32, u32),
    /// How many bytes it is written with.
    length: usize,
    /// Whether it follows a space.
    is_apart: bool,
    /// Whether it is the first of its line.
    is_first: bool,
    /// Whether it is a name that no longer stands for its macro.
    is_plain: bool,
}

/// What a source becomes.
pub(super) struct Preprocessed {
    /// The tokens, with [`Token::End`] at the end.
    pub lexemes: Vec<Lexeme>,
    /// 100 or 300.
    pub version: u32,
    /// The extensions that directives switched on.
    pub enabled: Features,
    /// Whether `#pragma STDGL invariant(all)` was given.
    pub is_invariant: bool,
}

/// All symbols, longer ones first.
const SYMBOLS: [&str; 47] = [
    "<<=", ">>=", "##", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=",
    "/=", "%=", "&=", "|=", "^=", "<<", ">>", "(", ")", "[", "]", "{", "}", ".", ",", ";", ":",
    "?", "+", "-", "*", "/", "%", "<", ">", "=", "!", "~", "&", "|", "^", "#",
];

/// Reads tokens from the text.
struct Reader<'a> {
    /// The text.
    text: &'a [u8],
    /// The next byte.
    at: usize,
    /// The number of the source and the line.
    place: (i32, u32),
    /// Whether nothing but spaces was read in this line.
    is_first: bool,
    /// How long names may be.
    longest: usize,
    /// Whether fractions may end in `f`.
    is_modern: bool,
}

impl Reader<'_> {
    /// Returns the length of a line's end at `at`, or 0.
    fn line_end(&self, at: usize) -> usize {
        match self.text.get(at..) {
            Some([b'\r', b'\n', ..]) => 2,
            Some([b'\r' | b'\n', ..]) => 1,
            _ => 0,
        }
    }

    /// Steps over joined lines, so that the next byte belongs to a token.
    fn join(&mut self) {
        while self.text.get(self.at) == Some(&b'\\') {
            let end = self.line_end(self.at + 1);
            if end == 0 {
                break;
            }
            self.at += 1 + end;
            self.place.1 = self.place.1.saturating_add(1);
        }
    }

    /// Returns the next byte, or 0 at the end.
    fn peek(&mut self) -> u8 {
        self.join();
        self.text.get(self.at).copied().unwrap_or(0)
    }

    /// Returns the byte after the next.
    fn peek_second(&mut self) -> u8 {
        self.join();
        let mut after = Reader {
            at: self.at + 1,
            ..*self
        };
        after.peek()
    }

    /// Steps over spaces and comments and says whether there were any.
    fn skip(&mut self) -> Result<bool, Fault> {
        let start = self.at;
        loop {
            match self.peek() {
                b' ' | b'\t' | 0x0b | 0x0c => self.at += 1,
                b'/' if self.peek_second() == b'/' => {
                    while !matches!(self.peek(), b'\n' | b'\r' | 0) {
                        self.at += 1;
                    }
                }
                b'/' if self.peek_second() == b'*' => self.skip_block()?,
                _ => return Ok(self.at > start),
            }
        }
    }

    /// Steps over a comment that ends in a star and a slash.
    fn skip_block(&mut self) -> Result<(), Fault> {
        self.peek_second();
        self.at += 1;
        self.peek();
        self.at += 1;
        loop {
            match self.peek() {
                0 if self.at >= self.text.len() => {
                    return Err(Fault::new(
                        self.place,
                        "EOF while in a comment",
                        "unexpected end of file found in comment",
                    ));
                }
                b'*' if self.peek_second() == b'/' => {
                    self.at += 1;
                    self.peek();
                    self.at += 1;
                    return Ok(());
                }
                b'\n' | b'\r' => {
                    self.at += self.line_end(self.at);
                    self.place.1 = self.place.1.saturating_add(1);
                }
                _ => self.at += 1,
            }
        }
    }

    /// Reads the next token. Ends of lines are tokens too.
    fn next(&mut self) -> Result<Lexeme, Fault> {
        let is_apart = self.skip()?;
        let byte = self.peek();
        let (place, start) = (self.place, self.at);
        let is_first = std::mem::replace(&mut self.is_first, false);
        let token = match byte {
            0 => Token::End,
            b'\n' | b'\r' => {
                self.at += self.line_end(self.at);
                self.place.1 = self.place.1.saturating_add(1);
                self.is_first = true;
                Token::Line
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let name = self.word();
                if name.len() > self.longest {
                    Token::Bad(name.into(), TOO_LONG)
                } else {
                    Token::Name(name.into())
                }
            }
            b'0'..=b'9' => self.number(),
            b'.' if self.peek_second().is_ascii_digit() => self.number(),
            _ => self.symbol(),
        };
        Ok(Lexeme {
            token,
            place,
            length: self.at - start,
            is_apart,
            is_first,
            is_plain: false,
        })
    }

    /// Reads letters and digits.
    fn word(&mut self) -> String {
        let mut word = String::new();
        while let byte @ (b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_') = self.peek() {
            word.push(char::from(byte));
            self.at += 1;
        }
        word
    }

    /// Reads a number and whatever hangs on it.
    fn number(&mut self) -> Token {
        let mut text = String::new();
        loop {
            let byte = self.peek();
            let is_sign = matches!(byte, b'+' | b'-')
                && text.ends_with(['e', 'E'])
                && !text.starts_with("0x")
                && !text.starts_with("0X");
            if !(byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_') || is_sign) {
                break;
            }
            text.push(char::from(byte));
            self.at += 1;
        }
        read_number(&text, self.is_modern)
    }

    /// Reads an operator or a character that has no meaning.
    fn symbol(&mut self) -> Token {
        let mut found = [0; 3];
        let mut ahead = Reader { ..*self };
        let mut ends = [self.at; 3];
        for (byte, end) in found.iter_mut().zip(&mut ends) {
            *byte = ahead.peek();
            ahead.at += 1;
            *end = ahead.at;
        }
        for symbol in SYMBOLS {
            if found.starts_with(symbol.as_bytes()) {
                for _ in 0..symbol.len() {
                    self.peek();
                    self.at += 1;
                }
                return Token::Symbol(symbol);
            }
        }
        let rest = &self.text[self.at..];
        let length = rest
            .iter()
            .skip(1)
            .take_while(|byte| (0x80..0xc0).contains(*byte))
            .count();
        let bad = String::from_utf8_lossy(&rest[..=length]).into_owned();
        self.at += length + 1;
        Token::Bad(bad.into(), "invalid character")
    }
}

/// Reads a number from its text.
fn read_number(text: &str, is_modern: bool) -> Token {
    let bad = |reason| Token::Bad(text.into(), reason);
    let (digits, is_uint) = match text.strip_suffix(['u', 'U']) {
        Some(digits) => (digits, true),
        None => (text, false),
    };
    let hex = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"));
    let (digits, radix) = match hex {
        Some(hex) => (hex, 16),
        None if digits.len() > 1 && digits.starts_with('0') => (&digits[1..], 8),
        None => (digits, 10),
    };
    if !digits.is_empty() && digits.chars().all(|digit| digit.is_digit(radix)) {
        if is_uint && !is_modern {
            return bad("invalid number");
        }
        return match u32::from_str_radix(digits, radix) {
            Ok(value) if is_uint => Token::Uint(value),
            Ok(value) => Token::Int(value),
            Err(_) => bad("integer overflow"),
        };
    }
    let fraction = if is_modern {
        text.strip_suffix(['f', 'F']).unwrap_or(text)
    } else {
        text
    };
    let is_fraction = fraction.contains(['.', 'e', 'E'])
        && fraction
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'));
    match fraction.parse::<f32>() {
        Ok(value) if is_fraction && is_modern => Token::Float(value),
        Ok(value) if is_fraction => Token::Float(value.min(f32::MAX)),
        _ => bad("invalid number"),
    }
}

/// A macro.
#[derive(Clone, Debug)]
struct Macro {
    /// The names of its parameters if it takes any.
    parameters: Option<Vec<Rc<str>>>,
    /// What it stands for.
    body: Rc<[Lexeme]>,
    /// Whether it was there from the start.
    is_built_in: bool,
}

/// What is still to be read while macros are replaced.
enum Piece {
    /// A token.
    Lexeme(Lexeme),
    /// The place at which a macro may be used again.
    End(Rc<str>),
}

/// A condition around lines.
struct Condition {
    /// Whether one of its parts was taken.
    was_taken: bool,
    /// Whether the lines around it are left out.
    is_dead: bool,
    /// Whether `#else` was seen.
    has_else: bool,
    /// Where it began.
    place: (i32, u32),
}

/// The preprocessor at work.
struct Preprocessor<'a> {
    /// The text that is left.
    reader: Reader<'a>,
    /// The macros by name.
    macros: HashMap<Rc<str>, Macro>,
    /// The macros being replaced.
    active: Vec<Rc<str>>,
    /// What macros left to read, the next at the end.
    pending: Vec<Piece>,
    /// How many tokens macros made.
    made: usize,
    /// The conditions around the current line.
    conditions: Vec<Condition>,
    /// Which extensions there are.
    features: Features,
    /// Whether a token of the program was already read.
    has_begun: bool,
    /// Whether a directive was already read.
    has_directive: bool,
    /// The result.
    out: Preprocessed,
}

/// Turns a source into tokens.
///
/// # Errors
/// The first fault of directives, macros or characters.
pub(super) fn preprocess(source: &str, features: Features) -> Result<Preprocessed, Fault> {
    let text = &source.as_bytes()[..source.find('\0').unwrap_or(source.len())];
    let version = find_version(text, features)?;
    let is_modern = version == 300;
    let mut macros = HashMap::new();
    let mut define = |name: &str, value: u32| {
        let lexeme = Lexeme {
            token: Token::Int(value),
            place: (0, 1),
            length: 1,
            is_apart: false,
            is_first: false,
            is_plain: false,
        };
        let body = Rc::from([lexeme]);
        macros.insert(
            Rc::from(name),
            Macro {
                parameters: None,
                body,
                is_built_in: true,
            },
        );
    };
    define("__VERSION__", version);
    define("GL_ES", 1);
    define("GL_FRAGMENT_PRECISION_HIGH", 1);
    define("__LINE__", 0);
    define("__FILE__", 0);
    if !is_modern {
        for (name, is_there) in extensions(&mut { features }) {
            if *is_there {
                define(name, 1);
            }
        }
    }
    let reader = Reader {
        text,
        at: 0,
        place: (0, 1),
        is_first: true,
        longest: if features.is_modern { 1024 } else { 256 },
        is_modern,
    };
    let mut preprocessor = Preprocessor {
        reader,
        macros,
        active: Vec::new(),
        pending: Vec::new(),
        made: 0,
        conditions: Vec::new(),
        features: if is_modern {
            Features::default()
        } else {
            features
        },
        has_begun: false,
        has_directive: false,
        out: Preprocessed {
            lexemes: Vec::new(),
            version,
            enabled: Features::default(),
            is_invariant: false,
        },
    };
    preprocessor.run()?;
    Ok(preprocessor.out)
}

/// Returns the extensions by name with whether they are there.
fn extensions(features: &mut Features) -> [(&'static str, &mut bool); 4] {
    [
        ("GL_OES_standard_derivatives", &mut features.derivatives),
        ("GL_EXT_frag_depth", &mut features.depth),
        ("GL_EXT_shader_texture_lod", &mut features.lod),
        ("GL_EXT_draw_buffers", &mut features.buffers),
    ]
}

/// Finds out the version a source is written in.
fn find_version(text: &[u8], features: Features) -> Result<u32, Fault> {
    let mut reader = Reader {
        text,
        at: 0,
        place: (0, 1),
        is_first: true,
        longest: 1024,
        is_modern: false,
    };
    let mut words = Vec::new();
    while let Ok(lexeme) = reader.next() {
        match lexeme.token {
            Token::End => break,
            Token::Line if words.is_empty() => {}
            Token::Line => break,
            token => words.push((token, lexeme.place)),
        }
        if words.len() > 4 {
            break;
        }
    }
    let is_named = |at: usize, name: &str| matches!(words.get(at), Some((Token::Name(word), _)) if &**word == name);
    if !matches!(words.first(), Some((Token::Symbol("#"), _))) || !is_named(1, "version") {
        return Ok(100);
    }
    let place = words[0].1;
    match &words[2..] {
        [(Token::Int(100), _)] => Ok(100),
        [(Token::Int(300), _), (Token::Name(es), _)] if &**es == "es" => {
            if !features.is_modern {
                Err(Fault::new(place, "", "unsupported shader version 300"))
            } else if place == (0, 1) {
                Ok(300)
            } else {
                let reason = "#version directive must occur on the first line of the shader";
                Err(Fault::new(place, "version", reason))
            }
        }
        [(Token::Int(100), _), (token, _), ..] | [(Token::Int(300), _), _, (token, _), ..] => {
            Err(Fault::new(place, token.to_string(), "unexpected token"))
        }
        [(Token::Int(300), _), (token, _)] => Err(Fault::new(
            place,
            token.to_string(),
            "invalid version directive",
        )),
        [(Token::Int(300), _)] => Err(Fault::new(
            place,
            "300",
            "missing 'es' in version directive",
        )),
        [(token @ Token::Int(_), _), ..] => Err(Fault::new(
            place,
            token.to_string(),
            "client/version number not supported",
        )),
        [(token, _), ..] => Err(Fault::new(
            place,
            token.to_string(),
            "invalid version number",
        )),
        [] => Err(Fault::new(place, "version", "invalid version directive")),
    }
}

impl Preprocessor<'_> {
    /// Reads the whole source.
    fn run(&mut self) -> Result<(), Fault> {
        loop {
            let lexeme = self.next_expanded()?;
            match &lexeme.token {
                Token::Bad(_, reason) => return Err(self.complain(&lexeme, reason)),
                Token::Symbol(symbol @ ("#" | "##")) => {
                    return Err(Fault::new(lexeme.place, *symbol, "invalid character"));
                }
                _ => {}
            }
            self.has_begun = true;
            let is_end = lexeme.token == Token::End;
            self.out.lexemes.push(lexeme);
            if is_end {
                break;
            }
            if self.out.lexemes.len() > MOST_TOKENS {
                return Err(Fault::whole("shader is too long"));
            }
        }
        match self.conditions.last() {
            Some(open) => {
                let reason = "unexpected end of file found in conditional block";
                Err(Fault::new(open.place, "if", reason))
            }
            None => Ok(()),
        }
    }

    /// Makes a fault at a token.
    fn complain(&self, lexeme: &Lexeme, reason: &str) -> Fault {
        Fault::new(lexeme.place, lexeme.token.to_string(), reason)
    }

    /// Reads a token of the program from the text and carries out directives
    /// before it.
    fn next_plain(&mut self) -> Result<Lexeme, Fault> {
        loop {
            let lexeme = self.reader.next()?;
            match lexeme.token {
                Token::Line => {}
                Token::Symbol("#") if lexeme.is_first => self.directive(lexeme.place)?,
                Token::End => return Ok(lexeme),
                _ if self.is_dead() => {}
                _ => return Ok(lexeme),
            }
        }
    }

    /// Says whether the current lines are left out.
    fn is_dead(&self) -> bool {
        self.conditions
            .last()
            .is_some_and(|condition| condition.is_dead)
    }

    /// Reads the rest of a directive's line.
    fn rest(&mut self) -> Result<Vec<Lexeme>, Fault> {
        let mut rest = Vec::new();
        loop {
            let lexeme = self.reader.next()?;
            match lexeme.token {
                Token::Line | Token::End => return Ok(rest),
                Token::Bad(_, TOO_LONG) => return Err(self.complain(&lexeme, TOO_LONG)),
                _ => rest.push(lexeme),
            }
        }
    }

    /// Carries out the directive after a number sign.
    fn directive(&mut self, place: (i32, u32)) -> Result<(), Fault> {
        let first = self.reader.next()?;
        let name = match &first.token {
            Token::Line | Token::End => return Ok(()),
            Token::Name(name) => name.clone(),
            _ if self.is_dead() => return self.rest().map(|_| ()),
            _ => return Err(self.complain(&first, "invalid directive name")),
        };
        let rest = self.rest()?;
        match &*name {
            "if" | "ifdef" | "ifndef" => return self.open(&name, place, &rest),
            "elif" | "else" | "endif" => return self.change(&name, place, &rest),
            _ if self.is_dead() => return Ok(()),
            _ => {}
        }
        let is_late = self.has_begun || std::mem::replace(&mut self.has_directive, true);
        match &*name {
            "define" => self.define(place, &rest),
            "undef" => self.undefine(place, &rest),
            "error" => Err(Fault::new(place, "", join(&rest))),
            "pragma" => {
                let words: Vec<String> = rest.iter().map(|part| part.token.to_string()).collect();
                if words.join(" ") == "STDGL invariant ( all )" {
                    self.out.is_invariant = true;
                }
                Ok(())
            }
            "extension" => self.extension(place, &rest),
            "version" if is_late => {
                let reason = "#version directive must occur before anything else, except for comments and white space";
                Err(Fault::new(place, "version", reason))
            }
            "version" => Ok(()),
            "line" => self.line(place, &rest),
            _ => Err(Fault::new(place, &*name, "invalid directive name")),
        }
    }

    /// Carries out `#if`, `#ifdef` and `#ifndef`.
    fn open(&mut self, name: &str, place: (i32, u32), rest: &[Lexeme]) -> Result<(), Fault> {
        if self.is_dead() {
            self.conditions.push(Condition {
                was_taken: true,
                is_dead: true,
                has_else: false,
                place,
            });
            return Ok(());
        }
        let holds = if name == "if" {
            self.condition(place, rest)?
        } else {
            let known = match rest {
                [
                    Lexeme {
                        token: Token::Name(known),
                        ..
                    },
                ] => known,
                [
                    Lexeme {
                        token: Token::Name(_),
                        ..
                    },
                    extra,
                    ..,
                ] => {
                    let reason = "unexpected token after conditional expression";
                    return Err(self.complain(extra, reason));
                }
                _ => return Err(Fault::new(place, name, "unexpected token")),
            };
            self.macros.contains_key(known) == (name == "ifdef")
        };
        self.conditions.push(Condition {
            was_taken: holds,
            is_dead: !holds,
            has_else: false,
            place,
        });
        Ok(())
    }

    /// Carries out `#elif`, `#else` and `#endif`.
    fn change(&mut self, name: &str, place: (i32, u32), rest: &[Lexeme]) -> Result<(), Fault> {
        let is_nested_dead = match self.conditions.len() {
            0 => {
                let reason = format!("unexpected #{name} found without a matching #if");
                return Err(Fault::new(place, name, reason));
            }
            1 => false,
            count => self.conditions[count - 2].is_dead,
        };
        if name != "elif"
            && !is_nested_dead
            && let Some(extra) = rest.first()
        {
            return Err(self.complain(extra, "unexpected token after conditional expression"));
        }
        if name == "endif" {
            self.conditions.pop();
            return Ok(());
        }
        let last = self.conditions.last().expect("a condition is open");
        if last.has_else {
            let reason = format!("unexpected #{name} found after another #else");
            return Err(Fault::new(place, name, reason));
        }
        let was_taken = last.was_taken;
        let holds =
            !was_taken && !is_nested_dead && (name == "else" || self.condition(place, rest)?);
        let last = self.conditions.last_mut().expect("a condition is open");
        last.has_else = name == "else";
        last.was_taken |= holds;
        last.is_dead = !holds;
        Ok(())
    }

    /// Carries out `#define`.
    fn define(&mut self, place: (i32, u32), rest: &[Lexeme]) -> Result<(), Fault> {
        let name = self.macro_name(place, rest)?;
        let mut at = 1;
        let mut parameters = None;
        if let Some(Lexeme {
            token: Token::Symbol("("),
            is_apart: false,
            ..
        }) = rest.get(1)
        {
            let mut names: Vec<Rc<str>> = Vec::new();
            at = 2;
            loop {
                match rest.get(at).map(|lexeme| &lexeme.token) {
                    Some(Token::Symbol(")")) if names.is_empty() => {
                        at += 1;
                        break;
                    }
                    Some(Token::Name(parameter)) => {
                        if names.contains(parameter) {
                            let reason = "duplicate macro parameter name";
                            return Err(Fault::new(place, &**parameter, reason));
                        }
                        names.push(parameter.clone());
                    }
                    _ => return Err(Fault::new(place, &*name, "unexpected token")),
                }
                at += 2;
                match rest.get(at - 1).map(|lexeme| &lexeme.token) {
                    Some(Token::Symbol(",")) => {}
                    Some(Token::Symbol(")")) => break,
                    _ => return Err(Fault::new(place, &*name, "unexpected token")),
                }
                if !matches!(
                    rest.get(at).map(|lexeme| &lexeme.token),
                    Some(Token::Name(_))
                ) {
                    return Err(Fault::new(place, &*name, "unexpected token"));
                }
            }
            parameters = Some(names);
        }
        let mut body: Vec<Lexeme> = rest[at..].to_vec();
        if let Some(first) = body.first_mut() {
            first.is_apart = false;
        }
        if let Some(old) = self.macros.get(&name) {
            let is_same = old.parameters == parameters
                && old.body.len() == body.len()
                && old.body.iter().zip(&body).all(|(old, new)| {
                    old.token == new.token
                        && old.length == new.length
                        && old.is_apart == new.is_apart
                });
            if !is_same {
                return Err(Fault::new(place, &*name, "macro redefined"));
            }
        }
        self.macros.insert(
            name,
            Macro {
                parameters,
                body: body.into(),
                is_built_in: false,
            },
        );
        Ok(())
    }

    /// Checks the name `#define` and `#undef` are for.
    fn macro_name(&self, place: (i32, u32), rest: &[Lexeme]) -> Result<Rc<str>, Fault> {
        let name = match rest.first() {
            Some(Lexeme {
                token: Token::Name(name),
                ..
            }) => name.clone(),
            Some(lexeme) => {
                let reason = match lexeme.token {
                    Token::Bad(_, reason) => reason,
                    _ => "unexpected token",
                };
                return Err(self.complain(lexeme, reason));
            }
            None => return Err(Fault::new(place, "define", "unexpected token")),
        };
        if self
            .macros
            .get(&name)
            .is_some_and(|known| known.is_built_in)
        {
            return Err(Fault::new(place, &*name, "predefined macro redefined"));
        }
        if name.starts_with("GL_") || &*name == "defined" {
            return Err(Fault::new(place, &*name, "macro name is reserved"));
        }
        Ok(name)
    }

    /// Carries out `#undef`.
    fn undefine(&mut self, place: (i32, u32), rest: &[Lexeme]) -> Result<(), Fault> {
        let is_reserved = matches!(rest, [Lexeme { token: Token::Name(name), .. }]
            if name.starts_with("GL_") && !self.macros.contains_key(name));
        if is_reserved {
            return Ok(());
        }
        let name = self.macro_name(place, rest)?;
        if let Some(extra) = rest.get(1) {
            return Err(self.complain(extra, "unexpected token"));
        }
        self.macros.remove(&name);
        Ok(())
    }

    /// Carries out `#extension`.
    fn extension(&mut self, place: (i32, u32), rest: &[Lexeme]) -> Result<(), Fault> {
        let words: Vec<&Token> = rest.iter().map(|lexeme| &lexeme.token).collect();
        let (name, behavior) = match words[..] {
            [Token::Name(name), Token::Symbol(":"), Token::Name(behavior)] => (name, behavior),
            [
                Token::Name(_),
                Token::Symbol(":"),
                Token::Name(_),
                extra,
                ..,
            ] => {
                return Err(Fault::new(place, extra.to_string(), "unexpected token"));
            }
            _ => {
                let token = words
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                return Err(Fault::new(place, token, "invalid extension directive"));
            }
        };
        let is_on = match &**behavior {
            "require" | "enable" | "warn" => true,
            "disable" => false,
            _ => return Err(Fault::new(place, &**behavior, "behavior invalid")),
        };
        if self.has_begun && self.out.version == 300 {
            let reason =
                "extension directive must occur before any non-preprocessor tokens in ESSL3";
            return Err(Fault::new(place, &**name, reason));
        }
        if &**name == "all" {
            if matches!(&**behavior, "require" | "enable") {
                let reason = "extension cannot have 'require' or 'enable' behavior";
                return Err(Fault::new(place, "all", reason));
            }
            let mut there = self.features;
            for ((_, enabled), (_, there)) in extensions(&mut self.out.enabled)
                .into_iter()
                .zip(extensions(&mut there))
            {
                *enabled = is_on && *there;
            }
            return Ok(());
        }
        let mut there = self.features;
        for ((known, enabled), (_, there)) in extensions(&mut self.out.enabled)
            .into_iter()
            .zip(extensions(&mut there))
        {
            if known == &**name && *there {
                *enabled = is_on;
                return Ok(());
            }
        }
        if &**behavior == "require" {
            return Err(Fault::new(place, &**name, "extension is not supported"));
        }
        Ok(())
    }

    /// Carries out `#line`.
    fn line(&mut self, place: (i32, u32), rest: &[Lexeme]) -> Result<(), Fault> {
        let lexemes = self.expand(rest.to_vec(), 0)?;
        let mut sum = Sum {
            lexemes: &lexemes,
            at: 0,
            place,
            macros: &self.macros,
            depth: 0,
        };
        if lexemes.is_empty() {
            return Err(Fault::new(place, "line", "invalid line directive"));
        }
        let line = sum.binary(1, true)?;
        let file = if sum.at < lexemes.len() {
            Some(sum.binary(1, true)?)
        } else {
            None
        };
        if let Some(extra) = lexemes.get(sum.at) {
            return Err(Fault::new(
                place,
                extra.token.to_string(),
                "unexpected token",
            ));
        }
        self.reader.place = (file.unwrap_or(place.0), line.cast_unsigned());
        Ok(())
    }

    /// Computes the condition of `#if` or `#elif`.
    fn condition(&mut self, place: (i32, u32), rest: &[Lexeme]) -> Result<bool, Fault> {
        let mut lexemes = rest.to_vec();
        for at in 0..lexemes.len() {
            if lexemes[at].token == Token::Name("defined".into()) {
                let name = if matches!(
                    lexemes.get(at + 1),
                    Some(Lexeme {
                        token: Token::Symbol("("),
                        ..
                    })
                ) {
                    at + 2
                } else {
                    at + 1
                };
                for lexeme in lexemes.iter_mut().take(name + 1).skip(at) {
                    lexeme.is_plain = true;
                }
            }
        }
        let lexemes = self.expand(lexemes, 0)?;
        let mut sum = Sum {
            lexemes: &lexemes,
            at: 0,
            place,
            macros: &self.macros,
            depth: 0,
        };
        let value = sum.binary(1, true)?;
        match lexemes.get(sum.at) {
            Some(extra) => {
                let reason = "unexpected token after conditional expression";
                Err(Fault::new(place, extra.token.to_string(), reason))
            }
            None => Ok(value != 0),
        }
    }

    /// Replaces the macros in some tokens that stand on their own.
    fn expand(&mut self, lexemes: Vec<Lexeme>, depth: usize) -> Result<Vec<Lexeme>, Fault> {
        let outer = std::mem::take(&mut self.pending);
        self.pending
            .extend(lexemes.into_iter().rev().map(Piece::Lexeme));
        let mut out = Vec::new();
        while let Some(lexeme) = self.pop_expanded(false, depth)? {
            out.push(lexeme);
        }
        self.pending = outer;
        Ok(out)
    }

    /// Returns the next token of the program after macros are replaced.
    fn next_expanded(&mut self) -> Result<Lexeme, Fault> {
        let next = self.pop_expanded(true, 0)?;
        Ok(next.expect("the text ends in a token"))
    }

    /// Takes the next token without replacing macros, from the text too if
    /// `is_open`.
    fn pop(&mut self, is_open: bool) -> Result<Option<Lexeme>, Fault> {
        loop {
            match self.pending.pop() {
                Some(Piece::Lexeme(lexeme)) => return Ok(Some(lexeme)),
                Some(Piece::End(name)) => self.active.retain(|active| *active != name),
                None if is_open => return self.next_plain().map(Some),
                None => return Ok(None),
            }
        }
    }

    /// Takes the next token and replaces macros on the way.
    fn pop_expanded(&mut self, is_open: bool, depth: usize) -> Result<Option<Lexeme>, Fault> {
        while let Some(mut lexeme) = self.pop(is_open)? {
            let Token::Name(name) = &lexeme.token else {
                return Ok(Some(lexeme));
            };
            let name = name.clone();
            let Some(known) = self.macros.get(&name) else {
                return Ok(Some(lexeme));
            };
            if lexeme.is_plain || self.active.contains(&name) {
                lexeme.is_plain = true;
                return Ok(Some(lexeme));
            }
            let (mut place, body) = (lexeme.place, known.body.clone());
            if known.is_built_in && &*name == "__LINE__" {
                return Ok(Some(Lexeme {
                    token: Token::Int(place.1),
                    ..lexeme
                }));
            }
            if known.is_built_in && &*name == "__FILE__" {
                return Ok(Some(Lexeme {
                    token: Token::Int(place.0.cast_unsigned()),
                    ..lexeme
                }));
            }
            let body = match known.parameters.clone() {
                None => body.to_vec(),
                Some(parameters) => {
                    match self.pop(is_open)? {
                        Some(Lexeme {
                            token: Token::Symbol("("),
                            ..
                        }) => {}
                        next => {
                            self.pending.extend(next.map(Piece::Lexeme));
                            lexeme.is_plain = true;
                            return Ok(Some(lexeme));
                        }
                    }
                    let (arguments, end) =
                        self.arguments(&name, place, is_open, parameters.len(), depth)?;
                    place = end;
                    self.substitute(&body, &parameters, &arguments)?
                }
            };
            self.made += body.len() + 1;
            if self.made > MOST_TOKENS {
                return Err(Fault::new(place, &*name, "macro expansion is too long"));
            }
            self.active.push(name.clone());
            self.pending.push(Piece::End(name));
            self.pending.extend(
                body.into_iter()
                    .rev()
                    .map(|part| Piece::Lexeme(Lexeme { place, ..part })),
            );
        }
        Ok(None)
    }

    /// Reads the arguments of a macro up to the closing bracket and replaces
    /// the macros in them. Also returns the place of that bracket.
    #[expect(clippy::type_complexity, reason = "both parts go to different places")]
    fn arguments(
        &mut self,
        name: &str,
        place: (i32, u32),
        is_open: bool,
        count: usize,
        depth: usize,
    ) -> Result<(Vec<Vec<Lexeme>>, (i32, u32)), Fault> {
        if depth > MOST_DEPTH {
            return Err(Fault::new(place, name, "macros are nested too deeply"));
        }
        let mut arguments = vec![Vec::new()];
        let mut open = 0;
        let end = loop {
            let next = self.pop(is_open)?;
            let Some(mut lexeme) = next.filter(|lexeme| lexeme.token != Token::End) else {
                return Err(Fault::new(place, name, "unterminated macro invocation"));
            };
            if let Token::Name(name) = &lexeme.token {
                lexeme.is_plain |= self.active.contains(name);
            }
            match lexeme.token {
                Token::Symbol("(") => open += 1,
                Token::Symbol(")") if open == 0 => break lexeme.place,
                Token::Symbol(")") => open -= 1,
                Token::Symbol(",") if open == 0 => {
                    arguments.push(Vec::new());
                    continue;
                }
                _ => {}
            }
            self.made += 1;
            if self.made > MOST_TOKENS {
                return Err(Fault::new(place, name, "macro expansion is too long"));
            }
            arguments
                .last_mut()
                .expect("there is an argument")
                .push(lexeme);
        };
        if count == 0 && arguments.len() == 1 && arguments[0].is_empty() {
            arguments.clear();
        }
        if arguments.len() != count {
            let reason = if arguments.len() < count {
                "Not enough arguments for macro"
            } else {
                "Too many arguments for macro"
            };
            return Err(Fault::new(place, name, reason));
        }
        let arguments = arguments
            .into_iter()
            .map(|argument| self.expand(argument, depth + 1))
            .collect::<Result<_, _>>()?;
        Ok((arguments, end))
    }

    /// Puts arguments into the body of a macro.
    fn substitute(
        &mut self,
        body: &[Lexeme],
        parameters: &[Rc<str>],
        arguments: &[Vec<Lexeme>],
    ) -> Result<Vec<Lexeme>, Fault> {
        let mut out: Vec<Lexeme> = Vec::with_capacity(body.len());
        for part in body {
            let at = match &part.token {
                Token::Name(name) => parameters.iter().position(|parameter| parameter == name),
                _ => None,
            };
            match at {
                Some(at) => out.extend(arguments[at].iter().cloned()),
                None => out.push(part.clone()),
            }
            if out.len() + self.made > MOST_TOKENS {
                return Err(Fault::new(part.place, "", "macro expansion is too long"));
            }
        }
        Ok(out)
    }
}

/// Puts tokens together again as a text.
fn join(lexemes: &[Lexeme]) -> String {
    let mut text = String::new();
    for lexeme in lexemes {
        if lexeme.is_apart {
            text.push(' ');
        }
        text += &lexeme.token.to_string();
    }
    text
}

/// Computes the conditions of directives.
struct Sum<'a> {
    /// The tokens.
    lexemes: &'a [Lexeme],
    /// The next of them.
    at: usize,
    /// Where the directive stands.
    place: (i32, u32),
    /// The macros `defined` asks for.
    macros: &'a HashMap<Rc<str>, Macro>,
    /// How many brackets and signs are open.
    depth: usize,
}

impl Sum<'_> {
    /// Returns how strongly an operator binds.
    fn strength(symbol: &str) -> usize {
        match symbol {
            "||" => 1,
            "&&" => 2,
            "|" => 3,
            "^" => 4,
            "&" => 5,
            "==" | "!=" => 6,
            "<" | ">" | "<=" | ">=" => 7,
            "<<" | ">>" => 8,
            "+" | "-" => 9,
            "*" | "/" | "%" => 10,
            _ => 0,
        }
    }

    /// Makes a fault at the next token.
    fn fault(&self, reason: &str) -> Fault {
        let token = self
            .lexemes
            .get(self.at)
            .map(|lexeme| lexeme.token.to_string());
        Fault::new(
            self.place,
            token.unwrap_or_else(|| "syntax error".into()),
            reason,
        )
    }

    /// Computes operators that bind at least as strongly as `least`. Names
    /// without a meaning are only allowed if the value is not `needed`.
    fn binary(&mut self, least: usize, needed: bool) -> Result<i32, Fault> {
        let mut left = self.unary(needed)?;
        while let Some(Lexeme {
            token: Token::Symbol(symbol),
            ..
        }) = self.lexemes.get(self.at)
        {
            let strength = Self::strength(symbol);
            if strength < least.max(1) {
                break;
            }
            self.at += 1;
            let is_right_needed = needed
                && match *symbol {
                    "||" => left == 0,
                    "&&" => left != 0,
                    _ => true,
                };
            let right = self.binary(strength + 1, is_right_needed)?;
            left = match self.compute(symbol, left, right) {
                Some(value) => value,
                None if needed => return Err(self.fault("invalid expression")),
                None => 0,
            };
        }
        Ok(left)
    }

    /// Applies an operator, if the result has a meaning.
    fn compute(&self, symbol: &str, left: i32, right: i32) -> Option<i32> {
        let shift = u32::try_from(right).ok().filter(|by| *by < 32);
        Some(match symbol {
            "||" => i32::from(left != 0 || right != 0),
            "&&" => i32::from(left != 0 && right != 0),
            "|" => left | right,
            "^" => left ^ right,
            "&" => left & right,
            "==" => i32::from(left == right),
            "!=" => i32::from(left != right),
            "<" => i32::from(left < right),
            ">" => i32::from(left > right),
            "<=" => i32::from(left <= right),
            ">=" => i32::from(left >= right),
            "<<" => left << shift?,
            ">>" => left >> shift?,
            "+" => left.wrapping_add(right),
            "-" => left.wrapping_sub(right),
            "*" => left.wrapping_mul(right),
            "/" if right != 0 => left.wrapping_div(right),
            "%" if right != 0 => left.wrapping_rem(right),
            _ => return None,
        })
    }

    /// Computes signs, numbers, brackets and `defined`.
    fn unary(&mut self, needed: bool) -> Result<i32, Fault> {
        let Some(lexeme) = self.lexemes.get(self.at) else {
            return Err(self.fault("invalid expression"));
        };
        self.depth += 1;
        if self.depth > MOST_DEPTH {
            return Err(self.fault("expression is nested too deeply"));
        }
        self.at += 1;
        let value = match &lexeme.token {
            Token::Int(value) => value.cast_signed(),
            Token::Symbol("+") => self.unary(needed)?,
            Token::Symbol("-") => self.unary(needed)?.wrapping_neg(),
            Token::Symbol("~") => !self.unary(needed)?,
            Token::Symbol("!") => i32::from(self.unary(needed)? == 0),
            Token::Symbol("(") => {
                let value = self.binary(1, needed)?;
                self.close()?;
                value
            }
            Token::Name(name) if &**name == "defined" && lexeme.is_plain => {
                let is_closed = matches!(
                    self.lexemes.get(self.at),
                    Some(Lexeme {
                        token: Token::Symbol("("),
                        ..
                    })
                );
                self.at += usize::from(is_closed);
                let Some(Lexeme {
                    token: Token::Name(name),
                    ..
                }) = self.lexemes.get(self.at)
                else {
                    return Err(self.fault("unexpected token"));
                };
                self.at += 1;
                if is_closed {
                    self.close()?;
                }
                i32::from(self.macros.contains_key(name))
            }
            Token::Name(_) if !needed => 0,
            _ => {
                self.at -= 1;
                return Err(self.fault("unexpected token after conditional expression"));
            }
        };
        self.depth -= 1;
        Ok(value)
    }

    /// Takes a closing bracket.
    fn close(&mut self) -> Result<(), Fault> {
        if !matches!(
            self.lexemes.get(self.at),
            Some(Lexeme {
                token: Token::Symbol(")"),
                ..
            })
        ) {
            return Err(self.fault("unexpected token"));
        }
        self.at += 1;
        Ok(())
    }
}
