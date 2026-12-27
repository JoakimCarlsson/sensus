//! Splits markup into tokens.
//!
//! The tokenizer looks ahead instead of keeping a state for every character: a
//! token is only taken once all of it has arrived, so input may be cut
//! anywhere.

use crate::entity::{self, Reference};
use dom::{Atom, Attribute, name};
use std::borrow::Cow;

/// How the text before the next tag is read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Ordinary markup.
    Data,
    /// Text with character references, up to the matching end tag.
    Rcdata,
    /// Text up to the matching end tag.
    Rawtext,
    /// A script, up to its end tag.
    Script,
    /// Text to the end of the input.
    Plaintext,
    /// A CDATA section.
    Cdata,
}

/// How comments inside a script hide its end tag.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Escape {
    /// Outside comments.
    None,
    /// Inside a comment.
    Single,
    /// Inside a script element inside a comment.
    Double,
}

/// A start or end tag.
#[derive(Clone, Debug)]
pub struct Tag {
    /// The name in lower case.
    pub name: Atom,
    /// Whether the tag ends with `/>`.
    pub self_closing: bool,
    /// Attributes in source order, without repeated names.
    pub attributes: Vec<Attribute>,
}

impl Tag {
    /// Creates a tag without attributes.
    pub fn new(name: Atom) -> Self {
        Tag {
            name,
            self_closing: false,
            attributes: Vec::new(),
        }
    }

    /// Returns the value of an attribute.
    pub fn attribute(&self, local: Atom) -> Option<&str> {
        self.attributes
            .iter()
            .find(|item| item.local == local)
            .map(|item| &*item.value)
    }
}

/// A document type declaration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doctype {
    /// The name in lower case.
    pub name: Option<String>,
    /// The public identifier.
    pub public: Option<String>,
    /// The system identifier.
    pub system: Option<String>,
    /// Whether mistakes in the declaration ask for quirks mode.
    pub force_quirks: bool,
}

/// A piece of markup.
#[derive(Debug)]
pub enum Token<'a> {
    /// A document type declaration.
    Doctype(Doctype),
    /// A start tag.
    Start(Tag),
    /// An end tag.
    End(Tag),
    /// A comment.
    Comment(Cow<'a, str>),
    /// A processing instruction: its target and data.
    Instruction(&'a str, Cow<'a, str>),
    /// Text without NUL characters.
    Text(&'a str),
    /// A NUL character in text.
    Null,
    /// The end of the input.
    End0fInput,
}

/// Cuts input into tokens.
pub struct Tokenizer {
    /// Input with normalized line ends that was not dropped yet.
    buffer: String,
    /// Offset of the first byte not taken yet.
    at: usize,
    /// Offset at which written text goes, while a script runs.
    insertion: Option<usize>,
    /// Whether the last input ended with a carriage return.
    after_return: bool,
    /// Whether no more input will come.
    finished: bool,
    /// How text is read.
    state: State,
    /// How deep a script is in comments.
    escape: Escape,
    /// Hyphens just before `at` inside a script, up to two.
    hyphens: u8,
    /// Name of the last start tag, which ends raw text.
    last_start: Atom,
    /// A replacement text to hand out before anything else.
    replacement: String,
    /// Up to where line ends were counted and how many there were.
    counted: (usize, u32),
}

/// Reports whether HTML treats the byte as white space.
fn is_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0c' | b' ')
}

/// Finds a byte.
#[inline]
fn find(bytes: &[u8], wanted: impl Fn(u8) -> bool) -> Option<usize> {
    bytes.iter().position(|byte| wanted(*byte))
}

/// Replaces NUL characters.
fn clean(text: &str) -> Cow<'_, str> {
    if text.as_bytes().contains(&0) {
        text.replace('\0', "\u{fffd}").into()
    } else {
        text.into()
    }
}

/// Interns a name in lower case, without NUL characters.
fn lower_atom(text: &str) -> Atom {
    if text
        .bytes()
        .any(|byte| byte.is_ascii_uppercase() || byte == 0)
    {
        Atom::new(&clean(text).to_ascii_lowercase())
    } else {
        Atom::new(text)
    }
}

impl Default for Tokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Tokenizer {
    /// Creates a tokenizer without input.
    pub fn new() -> Self {
        Tokenizer {
            buffer: String::new(),
            at: 0,
            insertion: None,
            after_return: false,
            finished: false,
            state: State::Data,
            escape: Escape::None,
            hyphens: 0,
            last_start: Atom::EMPTY,
            replacement: String::new(),
            counted: (0, 0),
        }
    }

    /// Adds input at the end.
    pub fn feed(&mut self, text: &str) {
        if self.at > 64 * 1024 && self.insertion.is_none() {
            self.line();
            self.buffer.drain(..self.at);
            self.at = 0;
            self.counted.0 = 0;
        }
        let text = match text.strip_prefix('\n') {
            Some(rest) if self.after_return => rest,
            _ => text,
        };
        if !text.is_empty() {
            self.after_return = text.ends_with('\r');
        }
        push_lines(&mut self.buffer, text);
    }

    /// Returns the line that is read, counted from 1.
    pub fn line(&mut self) -> u32 {
        let (from, count) = self.counted;
        let passed = &self.buffer.as_bytes()[from.min(self.at)..self.at];
        let ends = passed.iter().filter(|byte| **byte == b'\n').count();
        self.counted = (self.at, count + ends as u32);
        self.counted.1 + 1
    }

    /// Adds text at the insertion point, before input that was not read yet.
    pub fn write(&mut self, text: &str) {
        let at = self.insertion.unwrap_or(self.at);
        let mut clean = String::with_capacity(text.len());
        push_lines(&mut clean, text);
        self.buffer.insert_str(at, &clean);
        if let Some(insertion) = &mut self.insertion {
            *insertion += clean.len();
        }
    }

    /// Makes `write` add text here, and returns the previous insertion point
    /// as a distance from the end of the input.
    pub fn open_insertion(&mut self) -> Option<usize> {
        let old = self.insertion.map(|at| self.buffer.len() - at);
        self.insertion = Some(self.at);
        old
    }

    /// Restores the insertion point that `open_insertion` returned.
    pub fn close_insertion(&mut self, old: Option<usize>) {
        self.insertion = old.map(|distance| self.buffer.len() - distance);
    }

    /// Says that no more input will come.
    pub fn finish(&mut self) {
        self.finished = true;
    }

    /// Returns the input that was not read yet.
    pub fn rest(&self) -> &str {
        &self.buffer[self.at..]
    }

    /// Changes how text is read.
    pub fn set_state(&mut self, state: State) {
        self.state = state;
        self.escape = Escape::None;
        self.hyphens = 0;
    }

    /// Sets the name whose end tag ends raw text.
    pub fn set_last_start(&mut self, name: Atom) {
        self.last_start = name;
    }

    /// Returns the input that may be read now: while a script writes, only
    /// what comes before the insertion point.
    fn limit_rest(&self) -> &str {
        &self.buffer[self.at..self.insertion.unwrap_or(self.buffer.len())]
    }

    /// Returns whether the readable input is all there will be.
    fn complete(&self) -> bool {
        self.finished && self.insertion.is_none()
    }

    /// Takes the next token, or returns `None` when more input is needed.
    /// `cdata` says whether CDATA sections are allowed here.
    pub fn next(&mut self, cdata: bool) -> Option<Token<'_>> {
        loop {
            if self.limit_rest().is_empty() {
                return self.complete().then_some(Token::End0fInput);
            }
            match self.state {
                State::Data => {
                    if self.buffer.as_bytes()[self.at] != b'<' {
                        return self.text(true);
                    }
                    let start = self.at;
                    match self.markup(cdata) {
                        Markup::Token(Item::Text(length)) => {
                            self.at = start + length;
                            return Some(Token::Text(&self.buffer[start..start + length]));
                        }
                        Markup::Token(item) => return Some(self.build(item)),
                        Markup::Skipped => {}
                        Markup::Wait => return None,
                    }
                }
                State::Rcdata | State::Rawtext => return self.raw_text(),
                State::Script => return self.script_text(),
                State::Plaintext if self.buffer.as_bytes()[self.at] == 0 => {
                    self.at += 1;
                    return Some(Token::Text("\u{fffd}"));
                }
                State::Plaintext => return self.text(false),
                State::Cdata if self.buffer.as_bytes()[self.at] == 0 => {
                    self.at += 1;
                    return Some(Token::Null);
                }
                State::Cdata => {
                    if let Some(token) = self.cdata_text() {
                        let (start, end) = token;
                        return Some(Token::Text(&self.buffer[start..end]));
                    }
                    if self.state == State::Cdata {
                        return None;
                    }
                }
            }
        }
    }

    /// Turns the description of a token into the token.
    fn build(&self, item: Item) -> Token<'_> {
        match item {
            Item::Text(length) => Token::Text(&self.buffer[self.at - length..self.at]),
            Item::Doctype(doctype) => Token::Doctype(doctype),
            Item::Start(tag) => Token::Start(tag),
            Item::End(tag) => Token::End(tag),
            Item::Comment(start, end) => Token::Comment(clean(&self.buffer[start..end])),
            Item::Instruction(start, middle, data, end) => {
                Token::Instruction(&self.buffer[start..middle], clean(&self.buffer[data..end]))
            }
        }
    }

    /// Takes text up to a tag or NUL, or one character reference.
    fn text(&mut self, markup: bool) -> Option<Token<'_>> {
        let start = self.at;
        let rest = self.limit_rest();
        let bytes = rest.as_bytes();
        match bytes[0] {
            0 => {
                self.at += 1;
                return Some(Token::Null);
            }
            b'&' if markup => return self.reference(),
            _ => {}
        }
        let end = if markup {
            find(bytes, |byte| matches!(byte, b'<' | b'&' | 0))
        } else {
            find(bytes, |byte| byte == 0)
        };
        self.at += end.unwrap_or(bytes.len());
        Some(Token::Text(&self.buffer[start..self.at]))
    }

    /// Takes the ampersand at the current position and what belongs to it.
    fn reference(&mut self) -> Option<Token<'_>> {
        let start = self.at;
        match entity::read(&self.limit_rest()[1..], false, self.complete()) {
            Reference::Unsure => None,
            Reference::None => {
                self.at += 1;
                Some(Token::Text(&self.buffer[start..self.at]))
            }
            Reference::Found(replacement, length) => {
                self.at += 1 + length;
                self.replacement.clear();
                replacement.push_to(&mut self.replacement);
                Some(Token::Text(&self.replacement))
            }
        }
    }

    /// Looks for the end tag that closes raw text at the current position.
    fn closing(&self) -> Closing {
        let bytes = self.limit_rest().as_bytes();
        let name = self.last_start.as_str().as_bytes();
        match matches_word(bytes, b"</", name) {
            Some(true) if !name.is_empty() => Closing::Yes,
            None if !self.complete() => Closing::Unsure,
            _ => Closing::No,
        }
    }

    /// Takes the end tag at the current position and leaves raw text.
    fn take_closing(&mut self) -> Option<Token<'_>> {
        match self.markup(false) {
            Markup::Token(item) => {
                self.set_state(State::Data);
                Some(self.build(item))
            }
            Markup::Skipped => Some(Token::End0fInput),
            Markup::Wait => None,
        }
    }

    /// Takes text or the end tag of an RCDATA or raw text element.
    fn raw_text(&mut self) -> Option<Token<'_>> {
        let start = self.at;
        let references = self.state == State::Rcdata;
        let bytes = self.limit_rest().as_bytes();
        let mut from = 0;
        match bytes[0] {
            0 => {
                self.at += 1;
                return Some(Token::Text("\u{fffd}"));
            }
            b'&' if references => return self.reference(),
            b'<' => match self.closing() {
                Closing::Yes => return self.take_closing(),
                Closing::Unsure => return None,
                Closing::No => from = 1,
            },
            _ => {}
        }
        let end = find(&bytes[from..], |byte| {
            byte == b'<' || byte == 0 || (references && byte == b'&')
        });
        self.at += end.map_or(bytes.len(), |end| from + end);
        Some(Token::Text(&self.buffer[start..self.at]))
    }

    /// Takes text or the end tag of a script.
    fn script_text(&mut self) -> Option<Token<'_>> {
        let start = self.at;
        let bytes = self.limit_rest().as_bytes();
        let mut length = 1;
        match bytes[0] {
            0 => {
                self.at += 1;
                self.hyphens = 0;
                return Some(Token::Text("\u{fffd}"));
            }
            b'-' if self.escape != Escape::None => self.hyphens = (self.hyphens + 1).min(2),
            b'>' if self.hyphens == 2 => {
                self.escape = Escape::None;
                self.hyphens = 0;
            }
            b'<' => match self.script_mark()? {
                0 => return self.take_closing(),
                taken => length = taken,
            },
            _ => {
                let escaped = self.escape != Escape::None;
                let end = find(bytes, |byte| {
                    byte == b'<' || byte == 0 || (escaped && byte == b'-')
                });
                length = end.unwrap_or(bytes.len());
                self.hyphens = 0;
            }
        }
        self.at += length;
        Some(Token::Text(&self.buffer[start..self.at]))
    }

    /// Handles a less-than sign in a script. Returns how many bytes are text,
    /// zero for the end tag, or `None` when more input is needed.
    fn script_mark(&mut self) -> Option<usize> {
        let bytes = self.limit_rest().as_bytes();
        let sure = self.complete();
        if self.escape == Escape::None {
            if bytes.starts_with(b"<!--") {
                self.escape = Escape::Single;
                self.hyphens = 2;
                return Some(4);
            }
            if b"<!--".starts_with(bytes) && !sure {
                return None;
            }
        }
        if self.escape != Escape::Double {
            match self.closing() {
                Closing::Yes => return Some(0),
                Closing::Unsure => return None,
                Closing::No => {}
            }
        }
        let (prefix, next): (&[u8], _) = match self.escape {
            Escape::None => return Some(1),
            Escape::Single => (b"<", Escape::Double),
            Escape::Double => (b"</", Escape::Single),
        };
        let found = matches_word(bytes, prefix, b"script");
        self.hyphens = 0;
        match found {
            Some(true) => {
                self.escape = next;
                Some(prefix.len() + b"script".len())
            }
            None if !sure => None,
            _ => Some(1),
        }
    }

    /// Takes text of a CDATA section, or its end when there is no text left.
    fn cdata_text(&mut self) -> Option<(usize, usize)> {
        let start = self.at;
        let rest = self.limit_rest();
        let end = match rest.find("]]>") {
            Some(0) => {
                self.at += 3;
                self.state = State::Data;
                return None;
            }
            Some(end) => end,
            None if self.complete() => rest.len(),
            None => rest
                .trim_end_matches(']')
                .len()
                .max(rest.len().saturating_sub(2)),
        };
        let end = find(&rest.as_bytes()[..end], |byte| byte == 0).unwrap_or(end);
        self.at += end;
        (end > 0).then_some((start, self.at))
    }

    /// Takes the markup at the less-than sign at the current position.
    fn markup(&mut self, cdata: bool) -> Markup {
        let start = self.at;
        let complete = self.complete();
        let rest = self.limit_rest();
        let bytes = rest.as_bytes();
        let wait = |text: usize| {
            if complete {
                Markup::Token(Item::Text(text))
            } else {
                Markup::Wait
            }
        };
        match bytes.get(1) {
            None => wait(1),
            Some(byte) if byte.is_ascii_alphabetic() => self.tag(start + 1, true),
            Some(b'/') => match bytes.get(2) {
                None => wait(2),
                Some(byte) if byte.is_ascii_alphabetic() => self.tag(start + 2, false),
                Some(b'>') => {
                    self.at += 3;
                    Markup::Skipped
                }
                Some(_) => self.bogus_comment(start + 2),
            },
            Some(b'!') => {
                let after = &bytes[2..];
                let doctype = after.len().min(7);
                if after.starts_with(b"--") {
                    self.comment(start + 4)
                } else if after.len() >= 7 && after[..7].eq_ignore_ascii_case(b"doctype") {
                    self.doctype(start + 9)
                } else if cdata && after.starts_with(b"[CDATA[") {
                    self.at += 9;
                    self.state = State::Cdata;
                    Markup::Skipped
                } else if !complete
                    && (b"--".starts_with(after)
                        || after.eq_ignore_ascii_case(&b"doctype"[..doctype])
                        || (cdata && b"[CDATA[".starts_with(after)))
                {
                    Markup::Wait
                } else {
                    self.bogus_comment(start + 2)
                }
            }
            Some(b'?') => self.instruction(start + 1),
            Some(_) => Markup::Token(Item::Text(1)),
        }
    }

    /// Takes a comment that is not written as one, starting at `start`.
    fn bogus_comment(&mut self, start: usize) -> Markup {
        let limit = self.at + self.limit_rest().len();
        match find(&self.buffer.as_bytes()[start..limit], |byte| byte == b'>') {
            Some(length) => {
                self.at = start + length + 1;
                Markup::Token(Item::Comment(start, start + length))
            }
            None if self.complete() => {
                self.at = limit;
                Markup::Token(Item::Comment(start, limit))
            }
            None => Markup::Wait,
        }
    }

    /// Takes the comment whose text starts at `start`.
    fn comment(&mut self, start: usize) -> Markup {
        let limit = self.at + self.limit_rest().len();
        let bytes = &self.buffer.as_bytes()[start..limit];
        for quick in [&b">"[..], b"->"] {
            if bytes.starts_with(quick) {
                self.at = start + quick.len();
                return Markup::Token(Item::Comment(start, start));
            }
        }
        let mut from = 0;
        while let Some(at) = find(&bytes[from..], |byte| byte == b'-') {
            let first = from + at;
            let run = find(&bytes[first..], |byte| byte != b'-').unwrap_or(bytes.len() - first);
            let after = first + run;
            let taken = match (run >= 2, &bytes[after..]) {
                (true, [b'>', ..]) => 1,
                (true, [b'!', b'>', ..]) => 2,
                _ => {
                    from = after;
                    continue;
                }
            };
            self.at = start + after + taken;
            return Markup::Token(Item::Comment(start, start + after - 2));
        }
        if !self.complete() {
            return Markup::Wait;
        }
        let cut = [&b"--!"[..], b"--", b"-"]
            .into_iter()
            .find(|tail| bytes.ends_with(tail))
            .map_or(0, <[u8]>::len);
        self.at = limit;
        Markup::Token(Item::Comment(start, limit - cut))
    }

    /// Takes the processing instruction whose question mark is at `mark`.
    fn instruction(&mut self, mark: usize) -> Markup {
        let limit = self.at + self.limit_rest().len();
        let bytes = &self.buffer.as_bytes()[..limit];
        let start = mark + 1;
        let end = find(&bytes[start..], |byte| byte == b'>').map(|at| start + at);
        if end.is_none() && !self.complete() {
            return Markup::Wait;
        }
        let stop = end.unwrap_or(limit);
        let target = find(&bytes[start..stop], |byte| {
            !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        })
        .map_or(stop, |at| start + at);
        let name = &self.buffer[start..target];
        let begins = |byte: u8| byte.is_ascii_alphabetic() || byte == b'_';
        let valid = name.bytes().next().is_some_and(begins)
            && (target == stop || is_space(bytes[target]) || bytes[target] == b'?')
            && !name.eq_ignore_ascii_case("xml")
            && !name.eq_ignore_ascii_case("xml-stylesheet");
        if end.is_none() && (valid || start == limit) {
            self.at = limit;
            return Markup::Skipped;
        }
        if !valid {
            return self.bogus_comment(mark);
        }
        let mut close = stop;
        if bytes[target..stop].ends_with(b"?") {
            close -= 1;
        }
        let data =
            find(&bytes[target..close], |byte| !is_space(byte)).map_or(close, |at| target + at);
        self.at = stop + 1;
        Markup::Token(Item::Instruction(start, target, data, close))
    }

    /// Takes the document type declaration whose name part starts at `start`.
    fn doctype(&mut self, start: usize) -> Markup {
        let limit = self.at + self.limit_rest().len();
        let end = find(&self.buffer.as_bytes()[start..limit], |byte| byte == b'>');
        if end.is_none() && !self.complete() {
            return Markup::Wait;
        }
        let stop = end.map_or(limit, |end| start + end);
        let doctype = parse_doctype(&self.buffer[start..stop], end.is_none());
        self.at = (stop + 1).min(limit);
        Markup::Token(Item::Doctype(doctype))
    }

    /// Takes the tag whose name starts at `start`.
    fn tag(&mut self, start: usize, open: bool) -> Markup {
        let limit = self.at + self.limit_rest().len();
        let Some((mut tag, end)) = read_tag(&self.buffer[start..limit]) else {
            if self.complete() {
                self.at = limit;
                return Markup::Skipped;
            }
            return Markup::Wait;
        };
        self.at = start + end;
        if open {
            self.last_start = tag.name;
            Markup::Token(Item::Start(tag))
        } else {
            tag.attributes.clear();
            tag.self_closing = false;
            Markup::Token(Item::End(tag))
        }
    }
}

/// The description of a token, with offsets into the buffer.
enum Item {
    /// Text of this length.
    Text(usize),
    /// A document type declaration.
    Doctype(Doctype),
    /// A start tag.
    Start(Tag),
    /// An end tag.
    End(Tag),
    /// A comment between two offsets.
    Comment(usize, usize),
    /// An instruction: start and end of its target, then of its data.
    Instruction(usize, usize, usize, usize),
}

/// The outcome of reading markup.
enum Markup {
    /// A token.
    Token(Item),
    /// Something that yields no token.
    Skipped,
    /// More input is needed.
    Wait,
}

/// Whether an end tag closes the current raw text.
enum Closing {
    /// It does.
    Yes,
    /// It does not.
    No,
    /// More input is needed.
    Unsure,
}

/// Appends `text` with carriage returns turned into line feeds.
fn push_lines(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(at) = rest.find('\r') {
        out.push_str(&rest[..at]);
        out.push('\n');
        rest = &rest[at + 1..];
        rest = rest.strip_prefix('\n').unwrap_or(rest);
    }
    out.push_str(rest);
}

/// Reports whether `bytes` start with `prefix`, then `word` in any case, then
/// something that ends a name. Returns `None` when they are too short to say.
fn matches_word(bytes: &[u8], prefix: &[u8], word: &[u8]) -> Option<bool> {
    let shared = bytes.len().min(prefix.len());
    if bytes[..shared] != prefix[..shared] {
        return Some(false);
    }
    let rest = &bytes[shared..];
    let common = rest.len().min(word.len());
    if !rest[..common].eq_ignore_ascii_case(&word[..common]) {
        return Some(false);
    }
    let after = rest.get(word.len())?;
    Some(is_space(*after) || matches!(after, b'/' | b'>'))
}

/// Reads a tag from its name on. Returns it with the length it took, or `None`
/// when the text ends before the tag does.
fn read_tag(text: &str) -> Option<(Tag, usize)> {
    let bytes = text.as_bytes();
    let mut at = find(bytes, |byte| is_space(byte) || matches!(byte, b'/' | b'>'))?;
    let mut tag = Tag::new(lower_atom(&text[..at]));
    loop {
        at += find(&bytes[at..], |byte| !is_space(byte))?;
        match bytes[at] {
            b'>' => return Some((tag, at + 1)),
            b'/' => {
                at += 1;
                if *bytes.get(at)? == b'>' {
                    tag.self_closing = true;
                    return Some((tag, at + 1));
                }
                continue;
            }
            _ => {}
        }
        let start = at;
        at += 1;
        at += find(&bytes[at..], |byte| {
            is_space(byte) || matches!(byte, b'/' | b'>' | b'=')
        })?;
        let local = lower_atom(&text[start..at]);
        at += find(&bytes[at..], |byte| !is_space(byte))?;
        let mut value = "";
        if bytes[at] == b'=' {
            at += 1;
            at += find(&bytes[at..], |byte| !is_space(byte))?;
            match bytes[at] {
                quote @ (b'"' | b'\'') => {
                    let length = find(&bytes[at + 1..], |byte| byte == quote)?;
                    value = &text[at + 1..at + 1 + length];
                    at += length + 2;
                }
                b'>' => {}
                _ => {
                    let length = find(&bytes[at..], |byte| is_space(byte) || byte == b'>')?;
                    value = &text[at..at + length];
                    at += length;
                }
            }
        }
        if !tag.attributes.iter().any(|item| item.local == local) {
            let value = entity::decode_attribute(value);
            tag.attributes.push(Attribute::new(local, value));
        }
    }
}

/// Takes a quoted string from the start of `text`. A string that does not end
/// runs to the end of the text and is reported as broken.
fn quoted(text: &str) -> Option<(String, &str, bool)> {
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let text = &text[1..];
    Some(match text.find(quote) {
        Some(end) => (clean(&text[..end]).into(), &text[end + 1..], false),
        None => (clean(text).into(), "", true),
    })
}

/// Reads what stands between `<!DOCTYPE` and `>`. `cut` says that the input
/// ended before the declaration did.
fn parse_doctype(text: &str, cut: bool) -> Doctype {
    let mut doctype = Doctype {
        force_quirks: cut,
        ..Doctype::default()
    };
    let trim = |text: &'_ str| -> usize {
        find(text.as_bytes(), |byte| !is_space(byte)).unwrap_or(text.len())
    };
    let text = &text[trim(text)..];
    if text.is_empty() {
        doctype.force_quirks = true;
        return doctype;
    }
    let end = find(text.as_bytes(), is_space).unwrap_or(text.len());
    doctype.name = Some(clean(&text[..end]).to_ascii_lowercase());
    let rest = &text[end..];
    let rest = &rest[trim(rest)..];
    if rest.is_empty() {
        return doctype;
    }
    let keyword = rest.as_bytes().get(..6).map(<[u8]>::to_ascii_uppercase);
    let public = match keyword.as_deref() {
        Some(b"PUBLIC") => true,
        Some(b"SYSTEM") => false,
        _ => {
            doctype.force_quirks = true;
            return doctype;
        }
    };
    let rest = &rest[6..];
    let Some((mut first, mut after, mut broken)) = quoted(&rest[trim(rest)..]) else {
        doctype.force_quirks = true;
        return doctype;
    };
    if public {
        doctype.public = Some(first);
        doctype.force_quirks = broken || cut;
        after = &after[trim(after)..];
        if after.is_empty() {
            return doctype;
        }
        let Some(system) = quoted(after) else {
            doctype.force_quirks = true;
            return doctype;
        };
        (first, after, broken) = system;
    }
    doctype.system = Some(first);
    doctype.force_quirks = broken || (cut && trim(after) == after.len());
    doctype
}

/// Names whose content is read as text with character references.
pub(crate) const RCDATA_NAMES: [Atom; 2] = [name::title, name::textarea];
