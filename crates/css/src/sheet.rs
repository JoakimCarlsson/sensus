//! Style sheets and their rules.

use crate::asks::Asks;
use crate::block::{Block, LazyBlock, Source};
use crate::condition::{self, Condition, Support};
use crate::container::{ContainerQuery, read_containers};
use crate::function::{Function, Statement};
use crate::media::MediaList;
use crate::parse::{Context, Input, address, split};
use crate::selector::{Namespaces, SelectorList};
use crate::token::{Token, Tokenizer};
use crate::value::{Value, write_name, write_text};
use dom::{Atom, Namespace};
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::ops::Range;
use std::rc::{Rc, Weak};

/// A style sheet.
#[derive(Debug, Default)]
pub struct Sheet {
    /// The rules.
    pub rules: RefCell<Vec<Rc<Rule>>>,
    /// The source it was read from, without what was changed since.
    pub source: RefCell<Rc<Source>>,
    /// The namespaces it declares.
    pub namespaces: RefCell<Namespaces>,
    /// Whether it is not used.
    pub is_disabled: Cell<bool>,
    /// Whether programs may not know what it says.
    pub is_opaque: Cell<bool>,
    /// The queries it depends on.
    pub media: RefCell<MediaList>,
}

/// A rule.
#[derive(Debug)]
pub struct Rule {
    /// What it is.
    pub kind: RuleKind,
    /// The rules inside.
    pub rules: RefCell<Vec<Rc<Rule>>>,
    /// The rule around it.
    pub parent: RefCell<Weak<Rule>>,
}

/// The name and values of a rule that describes something, such as a font.
pub type Descriptors = RefCell<Vec<(Box<str>, Box<str>)>>;

/// What a rule is.
#[derive(Debug)]
pub enum RuleKind {
    /// Selectors with declarations.
    Style(RefCell<Rc<SelectorList>>, Rc<LazyBlock>),
    /// Declarations after a nested rule.
    Nested(Rc<LazyBlock>),
    /// `@import`
    Import(Box<Import>),
    /// `@namespace` with its prefix and address.
    Namespace(Option<Atom>, String),
    /// `@media`
    Media(RefCell<MediaList>),
    /// `@supports` with its condition and whether that holds.
    Supports(Condition<Support>, bool),
    /// `@container`
    Container(Vec<ContainerQuery>),
    /// `@layer` with rules.
    Layer(Option<String>),
    /// `@layer` with only names.
    LayerNames(Vec<String>),
    /// `@scope` with where it starts and ends.
    Scope(Option<SelectorList>, Option<SelectorList>),
    /// `@starting-style`
    Starting,
    /// `@font-face` with the sheet it is in.
    FontFace(Descriptors, Rc<Source>),
    /// `@keyframes`
    Keyframes(RefCell<Atom>),
    /// A keyframe with its places between 0 and 1.
    Keyframe(RefCell<Vec<f64>>, Rc<LazyBlock>),
    /// `@page` with its selector.
    Page(RefCell<String>, Rc<LazyBlock>),
    /// A box in the margin of a page.
    Margin(&'static str, Rc<LazyBlock>),
    /// `@counter-style`
    CounterStyle(RefCell<Atom>, Descriptors),
    /// `@property`
    Property(Atom, Descriptors),
    /// `@font-feature-values` with its source.
    FontFeatures(String, String),
    /// `@font-palette-values`
    FontPalette(Atom, Descriptors),
    /// `@position-try`
    PositionTry(Atom, Rc<LazyBlock>),
    /// `@view-transition`
    ViewTransition(Descriptors),
    /// `@function`
    Function(Rc<Function>),
}

/// Another style sheet that a rule brings in.
#[derive(Debug)]
pub struct Import {
    /// The address as it was written.
    pub text: String,
    /// The whole address, with what it asks of the request as `Asks::join` puts
    /// it.
    pub address: String,
    /// The layer: nothing, or a name that can be empty.
    pub layer: Option<String>,
    /// What must be supported.
    pub supports: Option<(Condition<Support>, bool)>,
    /// The queries it depends on.
    pub media: RefCell<MediaList>,
    /// The scope as it was written, with where it starts and ends.
    pub scope: Option<(String, Option<SelectorList>, Option<SelectorList>)>,
    /// The sheet, once it was loaded.
    pub sheet: RefCell<Option<Rc<Sheet>>>,
}

/// Reports whether a rule with `@` is known.
pub fn is_known_rule(name: &str) -> bool {
    matches!(
        name,
        "import"
            | "namespace"
            | "media"
            | "supports"
            | "container"
            | "layer"
            | "scope"
            | "starting-style"
            | "font-face"
            | "keyframes"
            | "-webkit-keyframes"
            | "page"
            | "counter-style"
            | "property"
            | "font-feature-values"
            | "font-palette-values"
            | "position-try"
            | "view-transition"
            | "function"
    )
}

/// The boxes in the margin of a page.
const MARGINS: [&str; 16] = [
    "top-left-corner",
    "top-left",
    "top-center",
    "top-right",
    "top-right-corner",
    "bottom-left-corner",
    "bottom-left",
    "bottom-center",
    "bottom-right",
    "bottom-right-corner",
    "left-top",
    "left-middle",
    "left-bottom",
    "right-top",
    "right-middle",
    "right-bottom",
];

/// Reads through the source of a sheet.
struct Scanner<'a> {
    /// The text.
    text: &'a str,
    /// The offset of the next byte.
    at: usize,
    /// Where it ends.
    end: usize,
}

impl<'a> Scanner<'a> {
    /// Returns the next byte, 0 at the end.
    #[inline]
    fn byte(&self) -> u8 {
        if self.at < self.end {
            self.text.as_bytes()[self.at]
        } else {
            0
        }
    }

    /// Reports whether the end was reached.
    fn is_done(&self) -> bool {
        self.at >= self.end
    }

    /// Skips spaces and comments.
    fn skip_space(&mut self) {
        while self.at < self.end {
            match self.byte() {
                b' ' | b'\t' | b'\n' | b'\r' | 0x0c => self.at += 1,
                b'/' if self.rest().starts_with("/*") => self.skip_comment(),
                _ => return,
            }
        }
    }

    /// Returns what is left.
    fn rest(&self) -> &'a str {
        &self.text[self.at..self.end]
    }

    /// Skips a comment.
    fn skip_comment(&mut self) {
        let rest = &self.rest()[2..];
        self.at = rest.find("*/").map_or(self.end, |end| self.at + end + 4);
    }

    /// Reports whether an at-keyword starts here. An `@` that no name follows
    /// is part of whatever rule it is in.
    fn is_at_keyword(&self) -> bool {
        let mut next = self.rest().bytes();
        next.next() == Some(b'@')
            && matches!(
                next.next(),
                Some(b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'-' | b'\\' | 128..)
            )
    }

    /// Skips a string.
    fn skip_string(&mut self, quote: u8) {
        self.at += 1;
        while self.at < self.end {
            match self.byte() {
                b'\\' => {
                    self.at += 1;
                    self.skip_hex_escape();
                }
                b'\n' => return,
                byte if byte == quote => {
                    self.at += 1;
                    return;
                }
                _ => {}
            }
            self.at += 1;
        }
        self.at = self.end;
    }

    /// Moves to the last byte of an escape in hex digits that starts here, if
    /// one does, so that a space or new line which ends it is part of it.
    fn skip_hex_escape(&mut self) {
        let bytes = self.text.as_bytes();
        let digits = bytes[self.at.min(self.end)..self.end]
            .iter()
            .take(6)
            .take_while(|byte| byte.is_ascii_hexdigit())
            .count();
        if digits == 0 {
            return;
        }
        self.at += digits;
        let is_ended = self.at < self.end && matches!(self.byte(), b' ' | b'\t' | b'\n');
        self.at -= usize::from(!is_ended);
    }

    /// Goes on to one of the wanted bytes outside of brackets, or to the end,
    /// and returns it. A closing curly bracket always ends the search.
    fn skim(&mut self, wanted: &[u8]) -> u8 {
        let bytes = self.text.as_bytes();
        let mut open: Vec<u8> = Vec::new();
        while self.at < self.end {
            let byte = bytes[self.at];
            if open.is_empty() && (byte == b'}' || wanted.contains(&byte)) {
                return byte;
            }
            match byte {
                b'"' | b'\'' => {
                    self.skip_string(byte);
                    continue;
                }
                b'/' if self.rest().starts_with("/*") => {
                    self.skip_comment();
                    continue;
                }
                b'\\' => self.at += 1,
                b'(' => {
                    let before = &self.text[..self.at];
                    let is_url = before.len() >= 3
                        && before.is_char_boundary(before.len() - 3)
                        && before[before.len() - 3..].eq_ignore_ascii_case("url");
                    if is_url && self.skip_url() {
                        continue;
                    }
                    open.push(b')');
                }
                b'[' => open.push(b']'),
                b'{' => open.push(b'}'),
                b')' | b']' | b'}' if open.last() == Some(&byte) => {
                    open.pop();
                }
                _ => {}
            }
            self.at += 1;
        }
        self.at = self.end;
        0
    }

    /// Skips an address without quotes, if there is one after the parenthesis.
    fn skip_url(&mut self) -> bool {
        let bytes = self.text.as_bytes();
        let mut at = self.at + 1;
        while at < self.end && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at < self.end && matches!(bytes[at], b'"' | b'\'') {
            return false;
        }
        while at < self.end && bytes[at] != b')' {
            at += 1 + usize::from(bytes[at] == b'\\');
        }
        self.at = (at + 1).min(self.end);
        true
    }

    /// Takes a name.
    fn name(&mut self) -> Option<String> {
        let mut tokenizer = Tokenizer::new(self.rest());
        let Some(Token::Ident(name)) = tokenizer.next() else {
            return None;
        };
        let name = name.into_owned();
        self.at += tokenizer.position();
        Some(name)
    }

    /// Takes the `@` a rule starts with and the name after it, which may be
    /// followed at once by a parenthesis. Without a name only the `@` is taken.
    fn at_keyword(&mut self) -> Option<String> {
        let mut tokenizer = Tokenizer::new(self.rest());
        let Some(Token::AtKeyword(name)) = tokenizer.next() else {
            self.at += 1;
            return None;
        };
        let name = name.into_owned();
        self.at += tokenizer.position();
        Some(name)
    }

    /// Skips a block after its opening bracket and returns where its inside
    /// is.
    fn block(&mut self) -> Range<usize> {
        let start = self.at;
        self.skim(b"");
        let end = self.at;
        self.at = (self.at + 1).min(self.end);
        start..end
    }
}

/// What rules are read with.
#[derive(Clone)]
struct Rules<'s> {
    /// The source.
    source: &'s Rc<Source>,
    /// The namespaces declared so far.
    namespaces: Namespaces,
    /// The selectors of the rule around.
    around: Option<SelectorList>,
    /// Whether the rules are right in `@scope`, where selectors may be
    /// relative to its root.
    is_scoped: bool,
    /// How deep the rules are.
    depth: usize,
}

/// How deep rules can be.
const MOST_DEPTH: usize = 200;

/// How far a sheet has come: rules that must be at its start.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd)]
enum Stage {
    /// Only layers so far.
    Start,
    /// Sheets were brought in.
    Imports,
    /// Namespaces were declared.
    Namespaces,
    /// Everything else.
    Body,
}

/// Why a rule could not be added.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RuleError {
    /// The place is beyond the end.
    Index,
    /// The rule is not valid.
    Syntax,
    /// The rule cannot be there.
    Hierarchy,
    /// Namespaces cannot change any more.
    State,
}

/// Makes a rule.
fn make(kind: RuleKind, rules: Vec<Rc<Rule>>) -> Rc<Rule> {
    let rule = Rc::new(Rule {
        kind,
        rules: RefCell::new(rules),
        parent: RefCell::default(),
    });
    for inner in rule.rules.borrow().iter() {
        *inner.parent.borrow_mut() = Rc::downgrade(&rule);
    }
    rule
}

/// Reads the tokens of a text.
fn tokens(text: &str) -> Vec<Token<'_>> {
    Tokenizer::new(text).collect()
}

/// Reads a custom name that is the only thing in a text.
fn only_name(text: &str) -> Option<Atom> {
    let mut found = tokens(text)
        .into_iter()
        .filter(|token| *token != Token::Whitespace);
    match (found.next(), found.next()) {
        (Some(Token::Ident(name)), None) => Some(Atom::new(&name)),
        _ => None,
    }
}

/// Reads the name of a layer.
fn layer_name(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut wants_name = true;
    for token in tokens(text.trim()) {
        match token {
            Token::Ident(name) if wants_name => {
                let is_global = crate::Word::find(&name).is_some_and(crate::Word::is_global);
                if is_global {
                    return None;
                }
                write_name(&mut out, &name);
                wants_name = false;
            }
            Token::Delim('.') if !wants_name => {
                out.push('.');
                wants_name = true;
            }
            _ => return None,
        }
    }
    (!wants_name).then_some(out)
}

impl Rules<'_> {
    /// Returns the text of a range.
    fn text(&self, range: Range<usize>) -> &str {
        &self.source.text[range]
    }

    /// Reads rules, and declarations between them if `has_declarations` is
    /// set.
    fn list(&mut self, range: Range<usize>, has_declarations: bool, out: &mut Vec<Rc<Rule>>) {
        if self.depth > MOST_DEPTH {
            return;
        }
        let source = self.source.clone();
        let mut scanner = Scanner {
            text: &source.text,
            at: range.start,
            end: range.end,
        };
        let mut block = Block::default();
        let flush = |block: &mut Block, out: &mut Vec<Rc<Rule>>| {
            if !block.list.is_empty() {
                let block = Rc::new(LazyBlock::from(std::mem::take(block)));
                out.push(make(RuleKind::Nested(block), Vec::new()));
            }
        };
        loop {
            scanner.skip_space();
            if scanner.is_done() {
                break;
            }
            match scanner.byte() {
                b'}' | b';' => {
                    scanner.at += 1;
                    continue;
                }
                b'@' if scanner.is_at_keyword() => {
                    let rule = self.at_rule(&mut scanner, has_declarations);
                    if let Some(rule) = rule {
                        flush(&mut block, out);
                        out.push(rule);
                    }
                    continue;
                }
                _ => {}
            }
            if has_declarations && self.declaration(&mut scanner, &mut block) {
                continue;
            }
            if let Some(rule) = self.style(&mut scanner, has_declarations) {
                flush(&mut block, out);
                out.push(rule);
            }
        }
        flush(&mut block, out);
    }

    /// Reads a declaration. Nothing is taken if it is not valid.
    fn declaration(&self, scanner: &mut Scanner, block: &mut Block) -> bool {
        let start = scanner.at;
        let found = read_declaration(scanner, self.source.context(), block);
        if !found {
            scanner.at = start;
        }
        found
    }

    /// Reads a style rule.
    fn style(&mut self, scanner: &mut Scanner, is_nested: bool) -> Option<Rc<Rule>> {
        let start = scanner.at;
        let wanted: &[u8] = if is_nested { b"{;" } else { b"{" };
        let stop = loop {
            match scanner.skim(wanted) {
                b'}' if !is_nested => scanner.at += 1,
                other => break other,
            }
        };
        let prelude = start..scanner.at;
        scanner.at = (scanner.at + 1).min(scanner.end);
        if stop != b'{' {
            return None;
        }
        let inside = scanner.block();
        let tokens = tokens(self.source.text[prelude].trim_end());
        let selectors = self.selectors(&tokens)?;
        Some(self.style_with(selectors, inside))
    }

    /// Makes a style rule from its selectors and where its inside is.
    fn style_with(&mut self, selectors: SelectorList, inside: Range<usize>) -> Rc<Rule> {
        let text = self.text(inside.clone());
        if !text.contains(['{', '@']) {
            let block = Rc::new(LazyBlock::new(self.source.clone(), inside));
            return make(
                RuleKind::Style(RefCell::new(Rc::new(selectors)), block),
                Vec::new(),
            );
        }
        let mut inner = Rules {
            around: Some(selectors.clone()),
            is_scoped: false,
            depth: self.depth + 1,
            ..self.clone()
        };
        let mut rules = Vec::new();
        inner.list(inside, true, &mut rules);
        let block = match rules.first().map(|rule| &rule.kind) {
            Some(RuleKind::Nested(block)) => {
                let block = block.clone();
                rules.remove(0);
                block
            }
            _ => Rc::default(),
        };
        make(
            RuleKind::Style(RefCell::new(Rc::new(selectors)), block),
            rules,
        )
    }

    /// Reads descriptors.
    fn descriptors(&self, range: Range<usize>) -> Descriptors {
        self.descriptors_as(range, |_, value| Some(value.to_owned()))
    }

    /// Reads names with their texts as `read` returns them, leaving out those it
    /// refuses.
    fn descriptors_as(
        &self,
        range: Range<usize>,
        read: fn(&str, &str) -> Option<String>,
    ) -> Descriptors {
        let mut scanner = Scanner {
            text: &self.source.text,
            at: range.start,
            end: range.end,
        };
        let mut list: Vec<(Box<str>, Box<str>)> = Vec::new();
        loop {
            scanner.skip_space();
            if scanner.is_done() {
                return RefCell::new(list);
            }
            let name = scanner.name().map(|name| name.to_ascii_lowercase());
            scanner.skip_space();
            let has_colon = scanner.byte() == b':';
            scanner.at += usize::from(has_colon);
            let start = scanner.at;
            scanner.skim(b";");
            let value = self.source.text[start..scanner.at].trim();
            scanner.at = (scanner.at + 1).min(scanner.end);
            if let Some(name) = name
                && has_colon
                && !value.is_empty()
            {
                let name = match name.as_str() {
                    "font-width" => "font-stretch".to_owned(),
                    _ => name,
                };
                let Some(value) = read(&name, value) else {
                    continue;
                };
                list.retain(|(known, _)| **known != *name);
                list.push((name.into(), value.into()));
            }
        }
    }

    /// Reads the body of `@function`: local values, the result and the
    /// conditions around them. Anything else is left out.
    fn statements(&self, range: Range<usize>, depth: usize) -> Vec<Statement> {
        let mut scanner = Scanner {
            text: &self.source.text,
            at: range.start,
            end: range.end,
        };
        let mut out = Vec::new();
        if depth > MOST_DEPTH {
            return out;
        }
        loop {
            scanner.skip_space();
            if scanner.is_done() {
                break;
            }
            if matches!(scanner.byte(), b';' | b'}') {
                scanner.at += 1;
                continue;
            }
            if scanner.byte() == b'@' {
                scanner.at += 1;
                let name = scanner.name().unwrap_or_default().to_ascii_lowercase();
                let start = scanner.at;
                let stop = scanner.skim(b"{;");
                let prelude = self.source.text[start..scanner.at].trim();
                scanner.at = (scanner.at + 1).min(scanner.end);
                if stop != b'{' {
                    continue;
                }
                let inside = scanner.block();
                let inner = || self.statements(inside.clone(), depth + 1);
                match name.as_str() {
                    "media" => out.push(Statement::Media(MediaList::parse(prelude), inner())),
                    "supports" => {
                        let namespaces = &self.namespaces;
                        let read = |input: &mut Input| condition::read_supports(input, namespaces);
                        if let Some(Some(condition)) = Input::with(prelude, read) {
                            let holds = condition::is_supported(&condition);
                            out.push(Statement::Supports(holds, inner()));
                        }
                    }
                    "container" => {
                        if let Some(queries) = read_containers(prelude) {
                            out.push(Statement::Container(queries, inner()));
                        }
                    }
                    _ => {}
                }
                continue;
            }
            let name = scanner.name();
            scanner.skip_space();
            let has_colon = scanner.byte() == b':';
            scanner.at += usize::from(has_colon);
            let start = scanner.at;
            scanner.skim(b";");
            let value = self.source.text[start..scanner.at].trim();
            scanner.at = (scanner.at + 1).min(scanner.end);
            let Some(name) = name.filter(|_| has_colon) else {
                continue;
            };
            let name = match name.eq_ignore_ascii_case("result") {
                true => "result",
                false if name.starts_with("--") && name.len() > 2 => &name,
                false => continue,
            };
            let mut read = Block::default();
            if read.read("--value", value, self.source.context())
                && !read.list.iter().any(|declaration| declaration.is_important)
            {
                out.push(Statement::Declare(Atom::new(name), value.to_owned()));
            }
        }
        out
    }

    /// Reads a rule that starts with `@`.
    fn at_rule(&mut self, scanner: &mut Scanner, is_nested: bool) -> Option<Rc<Rule>> {
        let name = scanner.at_keyword();
        let start = scanner.at;
        let stop = scanner.skim(b"{;");
        let prelude = self.source.text[start..scanner.at].to_owned();
        if stop == b'}' {
            return None;
        }
        scanner.at = (scanner.at + 1).min(scanner.end);
        let inside = (stop == b'{').then(|| scanner.block());
        let name = name?.to_ascii_lowercase();
        self.known_rule(&name, &prelude, inside, is_nested)
    }

    /// Reads the rules inside of another one.
    fn inner(&mut self, inside: Range<usize>, is_nested: bool) -> Vec<Rc<Rule>> {
        let mut rules = Vec::new();
        self.depth += 1;
        self.list(inside, is_nested, &mut rules);
        self.depth -= 1;
        rules
    }

    /// Makes a rule from its name, what follows it and where its inside is.
    fn known_rule(
        &mut self,
        name: &str,
        prelude: &str,
        inside: Option<Range<usize>>,
        is_nested: bool,
    ) -> Option<Rc<Rule>> {
        let prelude = prelude.trim();
        let Some(inside) = inside else {
            return match name {
                "property" => property_statement(prelude)
                    .map(|(name, list)| make(RuleKind::Property(name, list), Vec::new())),
                "import" if self.depth == 0 && !is_nested => self.import(prelude),
                "namespace" if self.depth == 0 && !is_nested => self.namespace(prelude),
                "layer" => {
                    let names = prelude
                        .split(',')
                        .map(layer_name)
                        .collect::<Option<Vec<_>>>()?;
                    Some(make(RuleKind::LayerNames(names), Vec::new()))
                }
                _ => None,
            };
        };
        match name {
            "media" => {
                let media = MediaList::parse(prelude);
                let rules = self.inner(inside, is_nested);
                Some(make(RuleKind::Media(RefCell::new(media)), rules))
            }
            "supports" => {
                let namespaces = &self.namespaces;
                let read = |input: &mut Input| condition::read_supports(input, namespaces);
                let condition = Input::with(prelude, read)??;
                let holds = condition::is_supported(&condition);
                let rules = self.inner(inside, is_nested);
                Some(make(RuleKind::Supports(condition, holds), rules))
            }
            "container" => {
                let queries = read_containers(prelude)?;
                let rules = self.inner(inside, is_nested);
                Some(make(RuleKind::Container(queries), rules))
            }
            "layer" => {
                let name = if prelude.is_empty() {
                    None
                } else {
                    Some(layer_name(prelude)?)
                };
                let rules = self.inner(inside, is_nested);
                Some(make(RuleKind::Layer(name), rules))
            }
            "scope" => {
                let (start, end) = self.scope(prelude)?;
                let mut inner = Rules {
                    around: None,
                    is_scoped: true,
                    depth: self.depth + 1,
                    ..self.clone()
                };
                let mut rules = Vec::new();
                inner.list(inside, true, &mut rules);
                Some(make(RuleKind::Scope(start, end), rules))
            }
            "starting-style" => {
                if !prelude.is_empty() {
                    return None;
                }
                let rules = self.inner(inside, is_nested);
                Some(make(RuleKind::Starting, rules))
            }
            _ if is_nested && !(self.is_scoped && self.around.is_none()) => None,
            "function" => {
                let mut function = crate::function::read_prelude(prelude)?;
                function.body = self.statements(inside, 0);
                Some(make(RuleKind::Function(Rc::new(function)), Vec::new()))
            }
            "font-face" => {
                if !prelude.is_empty() {
                    return None;
                }
                Some(make(
                    RuleKind::FontFace(
                        self.descriptors_as(inside, crate::descriptor::font_face),
                        self.source.clone(),
                    ),
                    Vec::new(),
                ))
            }
            "keyframes" | "-webkit-keyframes" => {
                let name = keyframes_name(prelude)?;
                let rules = self.keyframes(inside);
                Some(make(RuleKind::Keyframes(RefCell::new(name)), rules))
            }
            "page" => {
                let selector = page_selector(prelude)?;
                let mut inner = Vec::new();
                let block = self.page(inside, &mut inner);
                Some(make(RuleKind::Page(RefCell::new(selector), block), inner))
            }
            "counter-style" => {
                let name = only_name(prelude)?;
                let is_taken = crate::Word::find(name.as_str()).is_some_and(|word| {
                    word.is_global() || matches!(word, crate::Word::NONE | crate::Word::DISC)
                }) || matches!(
                    name.to_lowercase().as_str(),
                    "decimal" | "square" | "circle" | "disclosure-open" | "disclosure-closed"
                );
                if is_taken {
                    return None;
                }
                let list = self.descriptors_as(inside, |name, value| {
                    crate::counter::is_valid(name, value).then(|| value.to_owned())
                });
                Some(make(
                    RuleKind::CounterStyle(RefCell::new(name), list),
                    Vec::new(),
                ))
            }
            "property" => {
                let name = only_name(prelude).filter(|name| is_dashed(*name))?;
                Some(make(
                    RuleKind::Property(name, self.descriptors(inside)),
                    Vec::new(),
                ))
            }
            "font-feature-values" => {
                let text = self.text(inside).trim().to_owned();
                Some(make(
                    RuleKind::FontFeatures(prelude.to_owned(), text),
                    Vec::new(),
                ))
            }
            "font-palette-values" => {
                let name = only_name(prelude).filter(|name| name.as_str().starts_with("--"))?;
                Some(make(
                    RuleKind::FontPalette(
                        name,
                        self.descriptors_as(inside, crate::descriptor::palette),
                    ),
                    Vec::new(),
                ))
            }
            "position-try" => {
                let name = only_name(prelude).filter(|name| is_dashed(*name))?;
                let block = Rc::new(LazyBlock::fallback(self.source.clone(), inside));
                Some(make(RuleKind::PositionTry(name, block), Vec::new()))
            }
            "view-transition" => {
                if !prelude.is_empty() {
                    return None;
                }
                let list = self.descriptors_as(inside, crate::descriptor::view_transition);
                Some(make(RuleKind::ViewTransition(list), Vec::new()))
            }
            _ => None,
        }
    }

    /// Reads selectors as what is around them has it: relative to the rule
    /// around, or to the scoping root in `@scope`.
    fn selectors(&self, tokens: &[Token]) -> Option<SelectorList> {
        match &self.around {
            None if self.is_scoped => SelectorList::scoped(tokens, &self.namespaces),
            around => SelectorList::from_tokens(tokens, &self.namespaces, around.as_ref()),
        }
    }

    /// Reads where `@scope` starts and ends.
    fn scope(&self, prelude: &str) -> Option<(Option<SelectorList>, Option<SelectorList>)> {
        let pieces = split(prelude);
        let mut input = Input::new(prelude, &pieces);
        let list = |input: &mut Input, is_end: bool| {
            if !input.eat(&Token::ParenOpen) {
                return None;
            }
            let from = input.offset();
            let end = input.skip_group();
            let tokens = tokens(input.between(from, end).trim());
            let list = if is_end {
                SelectorList::scoped(&tokens, &self.namespaces)?
            } else {
                self.selectors(&tokens)?
            };
            list.0
                .iter()
                .all(|selector| selector.pseudo.is_none())
                .then_some(list)
        };
        input.skip_space();
        let mut start = None;
        if input.peek() == Some(&Token::ParenOpen) {
            start = Some(list(&mut input, false)?);
        }
        input.skip_space();
        let mut end = None;
        if input.eat_word(crate::Word::TO) {
            input.skip_space();
            end = Some(list(&mut input, true)?);
            input.skip_space();
        }
        input.is_done().then_some((start, end))
    }

    /// Reads `@import`.
    fn import(&self, prelude: &str) -> Option<Rc<Rule>> {
        let pieces = split(prelude);
        let mut input = Input::new(prelude, &pieces);
        input.skip_space();
        let mut asks = Asks::default();
        let text = match input.next()? {
            Token::String(text) | Token::Url(text) => text.to_string(),
            Token::Function(name) if name.eq_ignore_ascii_case("url") => {
                input.skip_space();
                let Token::String(text) = input.next()? else {
                    return None;
                };
                asks = Asks::read(|| input.next().cloned())?;
                text.to_string()
            }
            _ => return None,
        };
        let Value::Url(full) = address(&text, &self.source.base) else {
            return None;
        };
        input.skip_space();
        let mut layer = None;
        let mut supports = None;
        let mut scope = None;
        let mark = input.mark();
        match input.next() {
            Some(Token::Ident(name)) if name.eq_ignore_ascii_case("layer") => {
                layer = Some(String::new());
            }
            Some(Token::Function(name)) if name.eq_ignore_ascii_case("layer") => {
                let from = input.offset();
                let end = input.skip_group();
                match layer_name(input.between(from, end)) {
                    Some(name) => layer = Some(name),
                    None => input.back(mark),
                }
            }
            _ => input.back(mark),
        }
        loop {
            input.skip_space();
            let mark = input.mark();
            let Some(Token::Function(name)) = input.next() else {
                input.back(mark);
                break;
            };
            let name = name.to_ascii_lowercase();
            let from = input.offset();
            let end = input.skip_group();
            let argument = input.between(from, end);
            match name.as_str() {
                "supports" if supports.is_none() => {
                    let read = |text: &str| {
                        Input::with(text, |input| {
                            condition::read_supports(input, &self.namespaces)
                        })
                        .flatten()
                    };
                    let condition = read(&format!("({})", argument.trim()))
                        .filter(|found| !matches!(found, Condition::Unknown(_)))
                        .or_else(|| read(argument))?;
                    let holds = condition::is_supported(&condition);
                    supports = Some((condition, holds));
                }
                "scope" if scope.is_none() => {
                    let text = argument.trim();
                    let whole = if text.starts_with('(') || text.is_empty() {
                        text.to_owned()
                    } else {
                        format!("({text})")
                    };
                    let (start, end) = self.scope(&whole)?;
                    scope = Some((text.to_owned(), start, end));
                }
                _ => {
                    input.back(mark);
                    break;
                }
            }
        }
        let media = MediaList::parse(&prelude[input.offset()..]);
        let import = Import {
            text,
            address: asks.join(&full.full),
            layer,
            supports,
            media: RefCell::new(media),
            scope,
            sheet: RefCell::default(),
        };
        Some(make(RuleKind::Import(Box::new(import)), Vec::new()))
    }

    /// Reads `@namespace` and declares it.
    fn namespace(&mut self, prelude: &str) -> Option<Rc<Rule>> {
        let pieces = split(prelude);
        let mut input = Input::new(prelude, &pieces);
        input.skip_space();
        let mut prefix = None;
        if let Some(Token::Ident(name)) = input.peek() {
            prefix = Some(Atom::new(name));
            input.next();
            input.skip_space();
        }
        let address = match input.next()? {
            Token::String(text) | Token::Url(text) => text.to_string(),
            Token::Function(name) if name.eq_ignore_ascii_case("url") => {
                input.skip_space();
                let Token::String(text) = input.next()? else {
                    return None;
                };
                input.skip_space();
                input.eat(&Token::ParenClose);
                text.to_string()
            }
            _ => return None,
        };
        input.skip_space();
        if !input.is_done() {
            return None;
        }
        let namespace = Namespace::from_url(&address);
        match prefix {
            Some(prefix) => {
                let prefixes = &mut self.namespaces.prefixes;
                prefixes.retain(|(known, _)| *known != prefix);
                prefixes.push((prefix, namespace));
            }
            None => self.namespaces.default = Some(namespace),
        }
        Some(make(RuleKind::Namespace(prefix, address), Vec::new()))
    }

    /// Reads keyframes.
    fn keyframes(&self, inside: Range<usize>) -> Vec<Rc<Rule>> {
        let mut scanner = Scanner {
            text: &self.source.text,
            at: inside.start,
            end: inside.end,
        };
        let mut rules = Vec::new();
        loop {
            scanner.skip_space();
            if scanner.is_done() {
                return rules;
            }
            let start = scanner.at;
            let stop = scanner.skim(b"{");
            let places = keyframe_places(&self.source.text[start..scanner.at]);
            scanner.at = (scanner.at + 1).min(scanner.end);
            if stop != b'{' {
                continue;
            }
            let inside = scanner.block();
            if let Some(places) = places {
                let block = Rc::new(LazyBlock::keyframe(self.source.clone(), inside));
                rules.push(make(
                    RuleKind::Keyframe(RefCell::new(places), block),
                    Vec::new(),
                ));
            }
        }
    }

    /// Reads the inside of `@page`.
    fn page(&self, inside: Range<usize>, rules: &mut Vec<Rc<Rule>>) -> Rc<LazyBlock> {
        let mut scanner = Scanner {
            text: &self.source.text,
            at: inside.start,
            end: inside.end,
        };
        let mut block = Block::default();
        loop {
            scanner.skip_space();
            if scanner.is_done() {
                return Rc::new(block.into());
            }
            if scanner.byte() == b'@' {
                scanner.at += 1;
                let name = scanner.name().map(|name| name.to_ascii_lowercase());
                let stop = scanner.skim(b"{;");
                scanner.at = (scanner.at + 1).min(scanner.end);
                if stop != b'{' {
                    continue;
                }
                let inside = scanner.block();
                let known = MARGINS
                    .iter()
                    .find(|known| Some(**known) == name.as_deref());
                if let Some(known) = known {
                    let block = Rc::new(LazyBlock::new(self.source.clone(), inside));
                    rules.push(make(RuleKind::Margin(known, block), Vec::new()));
                }
                continue;
            }
            if !self.declaration(&mut scanner, &mut block) {
                scanner.skim(b";");
                scanner.at = (scanner.at + 1).min(scanner.end);
            }
        }
    }
}

/// Reports whether a name starts with two dashes and has more.
fn is_dashed(name: Atom) -> bool {
    name.as_str().starts_with("--") && name.as_str().len() > 2
}

/// Reads the name of keyframes.
pub fn keyframes_name(text: &str) -> Option<Atom> {
    let mut found = tokens(text)
        .into_iter()
        .filter(|token| *token != Token::Whitespace);
    match (found.next(), found.next()) {
        (Some(Token::Ident(name)), None) => {
            let word = crate::Word::find(&name);
            let is_reserved = word.is_some_and(|word| {
                word.is_global() || matches!(word, crate::Word::NONE | crate::Word::DEFAULT)
            });
            (!is_reserved).then(|| Atom::new(&name))
        }
        (Some(Token::String(name)), None) if !name.is_empty() => Some(Atom::new(&name)),
        _ => None,
    }
}

/// Reads the places of a keyframe.
pub fn keyframe_places(text: &str) -> Option<Vec<f64>> {
    let mut places = Vec::new();
    let mut wants_more = true;
    for token in tokens(text) {
        match token {
            Token::Whitespace => {}
            Token::Comma if !wants_more => wants_more = true,
            Token::Percentage(number) if wants_more && (0.0..=100.0).contains(&number) => {
                places.push(number / 100.0);
                wants_more = false;
            }
            Token::Ident(name) if wants_more && name.eq_ignore_ascii_case("from") => {
                places.push(0.0);
                wants_more = false;
            }
            Token::Ident(name) if wants_more && name.eq_ignore_ascii_case("to") => {
                places.push(1.0);
                wants_more = false;
            }
            _ => return None,
        }
    }
    (!wants_more).then_some(places)
}

/// Reads the selectors of `@page` and brings them into one form.
pub fn page_selector(text: &str) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    if text.trim().is_empty() {
        return Some(String::new());
    }
    for part in text.split(',') {
        let mut made = String::new();
        let mut is_after_colon = false;
        for (at, token) in tokens(part.trim()).into_iter().enumerate() {
            match token {
                Token::Ident(name) if is_after_colon => {
                    let name = name.to_ascii_lowercase();
                    if !matches!(name.as_str(), "left" | "right" | "first" | "blank") {
                        return None;
                    }
                    made.push_str(&name);
                    is_after_colon = false;
                }
                Token::Ident(name) if at == 0 => write_name(&mut made, &name),
                Token::Colon if !is_after_colon => {
                    made.push(':');
                    is_after_colon = true;
                }
                _ => return None,
            }
        }
        if made.is_empty() || is_after_colon {
            return None;
        }
        out.push(made);
    }
    Some(out.join(", "))
}

/// Reads a declaration up to and with its semicolon, and adds what it sets.
/// Reports whether it is valid.
fn read_declaration(scanner: &mut Scanner, context: Context, block: &mut Block) -> bool {
    let Some(name) = scanner.name() else {
        return false;
    };
    scanner.skip_space();
    if scanner.byte() != b':' {
        return false;
    }
    scanner.at += 1;
    let start = scanner.at;
    scanner.skim(b";");
    let value = &scanner.text[start..scanner.at];
    scanner.at = (scanner.at + 1).min(scanner.end);
    if !name.starts_with("--")
        && value.contains('{')
        && Tokenizer::new(value).any(|token| token == Token::CurlyOpen)
    {
        return false;
    }
    block.read(&name, value, context)
}

/// Reads declarations, and leaves out what is not valid.
pub fn read_declarations(text: &str, context: Context, block: &mut Block) {
    let mut scanner = Scanner {
        text,
        at: 0,
        end: text.len(),
    };
    loop {
        scanner.skip_space();
        if scanner.is_done() {
            return;
        }
        if matches!(scanner.byte(), b';' | b'}') {
            scanner.at += 1;
            continue;
        }
        if scanner.byte() == b'@' {
            let stop = scanner.skim(b"{;");
            scanner.at = (scanner.at + 1).min(scanner.end);
            if stop == b'{' {
                scanner.block();
            }
            continue;
        }
        let start = scanner.at;
        if !read_declaration(&mut scanner, context, block) {
            scanner.at = start;
            scanner.skim(b";");
            scanner.at = (scanner.at + 1).min(scanner.end);
        }
    }
}

/// Returns how far a sheet is with a rule.
fn stage_of(rule: &Rule) -> Option<Stage> {
    match &rule.kind {
        RuleKind::LayerNames(_) => None,
        RuleKind::Import(_) => Some(Stage::Imports),
        RuleKind::Namespace(..) => Some(Stage::Namespaces),
        _ => Some(Stage::Body),
    }
}

impl Sheet {
    /// Reads a style sheet.
    pub fn parse(source: Source) -> Rc<Sheet> {
        let sheet = Rc::new(Sheet::default());
        sheet.replace(source);
        sheet
    }

    /// Returns what programs are told makes the requests of its rules, or
    /// nothing if they are not told of those.
    pub fn maker(&self) -> &'static str {
        if self.is_opaque.get() { "" } else { "css" }
    }

    /// Returns the first of it and the sheets it brings in that fits.
    pub fn find(self: &Rc<Sheet>, fits: &dyn Fn(&Sheet) -> bool) -> Option<Rc<Sheet>> {
        if fits(self) {
            return Some(Rc::clone(self));
        }
        let rules = self.rules.borrow();
        rules.iter().find_map(|rule| {
            let RuleKind::Import(import) = &rule.kind else {
                return None;
            };
            import.sheet.borrow().as_ref()?.find(fits)
        })
    }

    /// Reads other rules in place of the old ones.
    pub fn replace(&self, source: Source) {
        crate::parse::note_skips_in(&source.text);
        let source = Rc::new(source);
        let mut reader = Rules {
            source: &source,
            namespaces: Namespaces::default(),
            around: None,
            is_scoped: false,
            depth: 0,
        };
        let mut rules = Vec::new();
        reader.top(&mut rules);
        *self.namespaces.borrow_mut() = reader.namespaces;
        *self.rules.borrow_mut() = rules;
        *self.source.borrow_mut() = source;
    }

    /// Reads a single rule and adds it. `around` is the rule it goes into.
    ///
    /// # Errors
    ///
    /// Fails if the rule is not valid or cannot be at that place.
    pub fn insert(
        &self,
        text: &str,
        index: usize,
        around: Option<&Rc<Rule>>,
    ) -> Result<Rc<Rule>, RuleError> {
        let list = around.map_or(&self.rules, |rule| &rule.rules);
        if index > list.borrow().len() {
            return Err(RuleError::Index);
        }
        let own = self.source.borrow();
        let source = Rc::new(Source {
            text: text.to_owned(),
            base: own.base.clone(),
            is_quirky: own.is_quirky,
        });
        drop(own);
        let mut nesting = None;
        let mut is_nested = false;
        let mut is_scoped = false;
        let mut at = around.cloned();
        while let Some(rule) = at {
            match &rule.kind {
                RuleKind::Style(selectors, _) => {
                    nesting = Some((**selectors.borrow()).clone());
                    is_nested = true;
                    break;
                }
                RuleKind::Scope(..) => {
                    is_nested = true;
                    is_scoped = true;
                    break;
                }
                _ => {}
            }
            let parent = rule.parent.borrow().upgrade();
            at = parent;
        }
        let mut reader = Rules {
            source: &source,
            namespaces: self.namespaces.borrow().clone(),
            around: nesting,
            is_scoped,
            depth: 0,
        };
        let rule = reader.single(is_nested).ok_or(RuleError::Syntax)?;
        if let Some(around) = around {
            if matches!(rule.kind, RuleKind::Import(_) | RuleKind::Namespace(..)) {
                return Err(RuleError::Hierarchy);
            }
            *rule.parent.borrow_mut() = Rc::downgrade(around);
        } else {
            self.check_place(&rule, index)?;
            *self.namespaces.borrow_mut() = reader.namespaces;
        }
        list.borrow_mut().insert(index, rule.clone());
        Ok(rule)
    }

    /// Reports why a rule cannot be at a place of the sheet.
    fn check_place(&self, rule: &Rule, index: usize) -> Result<(), RuleError> {
        let rules = self.rules.borrow();
        let own = stage_of(rule);
        let before = rules[..index].iter().filter_map(|rule| stage_of(rule));
        let after = rules[index..].iter().filter_map(|rule| stage_of(rule));
        let mut before = before.collect::<Vec<_>>().into_iter();
        let mut after = after.collect::<Vec<_>>().into_iter();
        if let Some(own) = own {
            if before.any(|stage| stage > own) || after.any(|stage| stage < own) {
                return Err(RuleError::Hierarchy);
            }
            if own == Stage::Namespaces && after.any(|stage| stage == Stage::Body) {
                return Err(RuleError::State);
            }
        }
        if own == Some(Stage::Namespaces)
            && rules
                .iter()
                .any(|rule| stage_of(rule).is_none_or(|stage| stage == Stage::Body))
        {
            return Err(RuleError::State);
        }
        Ok(())
    }

    /// Removes a rule.
    ///
    /// # Errors
    ///
    /// Fails if there is no such rule or it cannot be removed.
    pub fn remove(&self, index: usize, around: Option<&Rule>) -> Result<(), RuleError> {
        let list = around.map_or(&self.rules, |rule| &rule.rules);
        let mut rules = list.borrow_mut();
        if index >= rules.len() {
            return Err(RuleError::Index);
        }
        let is_namespace = matches!(rules[index].kind, RuleKind::Namespace(..));
        let has_body = rules
            .iter()
            .any(|rule| !matches!(rule.kind, RuleKind::Import(_) | RuleKind::Namespace(..)));
        if is_namespace && has_body {
            return Err(RuleError::State);
        }
        let rule = rules.remove(index);
        *rule.parent.borrow_mut() = Weak::new();
        Ok(())
    }
}

impl Rules<'_> {
    /// Reads all rules of a sheet.
    fn top(&mut self, out: &mut Vec<Rc<Rule>>) {
        let source = self.source.clone();
        let mut scanner = Scanner {
            text: &source.text,
            at: 0,
            end: source.text.len(),
        };
        let mut stage = Stage::Start;
        loop {
            scanner.skip_space();
            if scanner.is_done() {
                return;
            }
            let rest = scanner.rest();
            if rest.starts_with("<!--") {
                scanner.at += 4;
                continue;
            }
            if rest.starts_with("-->") {
                scanner.at += 3;
                continue;
            }
            let rule = if scanner.is_at_keyword() {
                let before = self.namespaces.clone();
                let rule = self.at_rule(&mut scanner, false);
                let is_late = match rule.as_deref().map(|rule| &rule.kind) {
                    Some(RuleKind::Import(_)) => stage > Stage::Imports,
                    Some(RuleKind::Namespace(..)) => stage > Stage::Namespaces,
                    _ => false,
                };
                if is_late {
                    self.namespaces = before;
                    None
                } else {
                    rule
                }
            } else {
                self.style(&mut scanner, false)
            };
            if let Some(rule) = rule {
                match stage_of(&rule) {
                    Some(own) if own > stage => stage = own,
                    None if stage == Stage::Imports => stage = Stage::Namespaces,
                    _ => {}
                }
                out.push(rule);
            }
        }
    }

    /// Reads the only rule of a text.
    fn single(&mut self, is_nested: bool) -> Option<Rc<Rule>> {
        let source = self.source.clone();
        let mut scanner = Scanner {
            text: &source.text,
            at: 0,
            end: source.text.len(),
        };
        scanner.skip_space();
        if scanner.is_done() {
            return None;
        }
        let start = scanner.at;
        let rule = if scanner.byte() == b'@' {
            self.at_rule(&mut scanner, is_nested)
        } else {
            self.style(&mut scanner, is_nested)
        };
        scanner.skip_space();
        if rule.is_some() && scanner.is_done() {
            return rule;
        }
        if !is_nested {
            return None;
        }
        let mut block = Block::default();
        read_declarations(&source.text[start..], source.context(), &mut block);
        let is_empty = block.list.is_empty();
        (!is_empty).then(|| make(RuleKind::Nested(Rc::new(block.into())), Vec::new()))
    }
}

/// Reads the selectors of a rule again, as scripts set them.
pub fn read_selectors(sheet: Option<&Sheet>, rule: &Rule, text: &str) -> Option<SelectorList> {
    let namespaces = sheet.map(|sheet| sheet.namespaces.borrow().clone());
    let namespaces = namespaces.unwrap_or_default();
    let tokens = tokens(text.trim());
    let mut at = rule.parent.borrow().upgrade();
    while let Some(rule) = at {
        match &rule.kind {
            RuleKind::Style(selectors, _) => {
                let around = selectors.borrow();
                return SelectorList::from_tokens(&tokens, &namespaces, Some(&around));
            }
            RuleKind::Scope(..) => return SelectorList::scoped(&tokens, &namespaces),
            _ => {}
        }
        let parent = rule.parent.borrow().upgrade();
        at = parent;
    }
    SelectorList::from_tokens(&tokens, &namespaces, None)
}

/// Writes the rules inside of another one.
fn write_rules(out: &mut String, rules: &[Rc<Rule>]) {
    out.push_str(" {\n");
    for rule in rules {
        let text = rule.text();
        if text.is_empty() {
            continue;
        }
        for line in text.split('\n') {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push('}');
}

/// Writes descriptors.
/// Reads the short form of `@property`: a name, a type and after a colon the
/// initial value. The type is anything if there is none, and the property
/// inherits.
fn property_statement(prelude: &str) -> Option<(Atom, Descriptors)> {
    let (head, initial) = match prelude.split_once(':') {
        Some((head, initial)) => (head.trim(), Some(initial.trim())),
        None => (prelude, None),
    };
    let (name, kind) = match head.split_once(char::is_whitespace) {
        Some((name, kind)) => (name, kind.trim()),
        None => (head, ""),
    };
    let name = only_name(name).filter(|name| is_dashed(*name))?;
    let syntax = match kind {
        "" => "*".to_owned(),
        kind => crate::function::read_type(kind)?,
    };
    if initial.is_some_and(|text| text.contains('!')) {
        return None;
    }
    let mut list: Vec<(Box<str>, Box<str>)> = vec![
        ("syntax".into(), format!("\"{syntax}\"").into()),
        ("inherits".into(), "true".into()),
    ];
    if let Some(initial) = initial {
        list.push(("initial-value".into(), initial.into()));
    }
    Some((name, RefCell::new(list)))
}

fn write_descriptors(out: &mut String, list: &Descriptors) {
    out.push_str(" { ");
    for (name, value) in list.borrow().iter() {
        let _ = write!(out, "{name}: {value}; ");
    }
    out.push('}');
}

/// Writes declarations in brackets.
fn write_block(out: &mut String, block: &LazyBlock) {
    let text = block.get().write();
    out.push_str(" { ");
    out.push_str(&text);
    if !text.is_empty() {
        out.push(' ');
    }
    out.push('}');
}

/// Writes the places of a keyframe.
pub fn keyframe_text(places: &[f64]) -> String {
    let texts: Vec<String> = places
        .iter()
        .map(|place| Value::Percent(place * 100.0).to_string())
        .collect();
    texts.join(", ")
}

/// Writes where a scope starts and ends.
fn write_scope(out: &mut String, start: Option<&SelectorList>, end: Option<&SelectorList>) {
    if let Some(start) = start {
        let _ = write!(out, " ({start})");
    }
    if let Some(end) = end {
        let _ = write!(out, " to ({end})");
    }
}

impl Rule {
    /// Reports whether it matters only for the elements that selectors in it
    /// match.
    pub fn is_plain(&self) -> bool {
        let is_usual = matches!(
            self.kind,
            RuleKind::Style(..) | RuleKind::Nested(_) | RuleKind::Media(_) | RuleKind::Supports(..)
        );
        is_usual && self.rules.borrow().iter().all(|rule| rule.is_plain())
            || matches!(self.kind, RuleKind::Keyframes(_))
    }

    /// Returns the declarations.
    pub fn block(&self) -> Option<&Rc<LazyBlock>> {
        match &self.kind {
            RuleKind::Style(_, block)
            | RuleKind::Nested(block)
            | RuleKind::Keyframe(_, block)
            | RuleKind::Page(_, block)
            | RuleKind::Margin(_, block)
            | RuleKind::PositionTry(_, block) => Some(block),
            _ => None,
        }
    }

    /// Writes the rule.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let rules = self.rules.borrow();
        match &self.kind {
            RuleKind::Style(selectors, block) => {
                let _ = write!(out, "{}", selectors.borrow());
                if rules.is_empty() {
                    write_block(&mut out, block);
                    return out;
                }
                let text = block.get().write();
                out.push_str(" {\n");
                if !text.is_empty() {
                    let _ = writeln!(out, "  {text}");
                }
                let mut inner = String::new();
                write_rules(&mut inner, &rules);
                out.push_str(&inner[3..]);
            }
            RuleKind::Nested(block) => return block.get().write(),
            RuleKind::Import(import) => {
                out.push_str("@import url(");
                write_text(&mut out, &import.text);
                crate::asks::Asks::of(&import.address).1.write(&mut out);
                out.push(')');
                match import.layer.as_deref() {
                    None => {}
                    Some("") => out.push_str(" layer"),
                    Some(name) => {
                        let _ = write!(out, " layer({name})");
                    }
                }
                if let Some((condition, _)) = &import.supports {
                    let text = condition.to_string();
                    if text.starts_with('(')
                        && !matches!(condition, Condition::And(_) | Condition::Or(_))
                    {
                        let _ = write!(out, " supports{text}");
                    } else {
                        let _ = write!(out, " supports({text})");
                    }
                }
                if let Some((text, ..)) = &import.scope {
                    if text.is_empty() {
                        out.push_str(" scope");
                    } else {
                        let _ = write!(out, " scope({text})");
                    }
                }
                let media = import.media.borrow().to_string();
                if !media.is_empty() {
                    out.push(' ');
                    out.push_str(&media);
                }
                out.push(';');
            }
            RuleKind::Namespace(prefix, address) => {
                out.push_str("@namespace ");
                if let Some(prefix) = prefix {
                    write_name(&mut out, prefix.as_str());
                    out.push(' ');
                }
                out.push_str("url(");
                write_text(&mut out, address);
                out.push_str(");");
            }
            RuleKind::Media(media) => {
                let _ = write!(out, "@media {}", media.borrow());
                write_rules(&mut out, &rules);
            }
            RuleKind::Supports(condition, _) => {
                let _ = write!(out, "@supports {condition}");
                write_rules(&mut out, &rules);
            }
            RuleKind::Container(queries) => {
                let texts: Vec<String> = queries.iter().map(ContainerQuery::text).collect();
                let _ = write!(out, "@container {}", texts.join(", "));
                write_rules(&mut out, &rules);
            }
            RuleKind::Layer(name) => {
                out.push_str("@layer");
                if let Some(name) = name {
                    let _ = write!(out, " {name}");
                }
                write_rules(&mut out, &rules);
            }
            RuleKind::LayerNames(names) => {
                let _ = write!(out, "@layer {};", names.join(", "));
            }
            RuleKind::Scope(start, end) => {
                out.push_str("@scope");
                write_scope(&mut out, start.as_ref(), end.as_ref());
                write_rules(&mut out, &rules);
            }
            RuleKind::Starting => {
                out.push_str("@starting-style");
                write_rules(&mut out, &rules);
            }
            RuleKind::FontFace(list, _) => {
                out.push_str("@font-face");
                write_descriptors(&mut out, list);
            }
            RuleKind::Keyframes(name) => {
                out.push_str("@keyframes ");
                write_keyframes_name(&mut out, *name.borrow());
                out.push_str(" { \n");
                for rule in rules.iter() {
                    let _ = writeln!(out, "  {}", rule.text());
                }
                out.push('}');
            }
            RuleKind::Keyframe(places, block) => {
                out.push_str(&keyframe_text(&places.borrow()));
                write_block(&mut out, block);
            }
            RuleKind::Page(selector, block) => {
                out.push_str("@page");
                let selector = selector.borrow();
                if !selector.is_empty() {
                    let _ = write!(out, " {selector}");
                }
                let text = block.get().write();
                out.push_str(" { ");
                if !text.is_empty() {
                    let _ = write!(out, "{text} ");
                }
                for rule in rules.iter() {
                    let _ = write!(out, "{} ", rule.text());
                }
                out.push('}');
            }
            RuleKind::Margin(name, block) => {
                let _ = write!(out, "@{name}");
                write_block(&mut out, block);
            }
            RuleKind::CounterStyle(name, list) => {
                out.push_str("@counter-style ");
                write_name(&mut out, name.borrow().as_str());
                write_descriptors(&mut out, list);
            }
            RuleKind::Property(name, list) => {
                out.push_str("@property ");
                write_name(&mut out, name.as_str());
                out.push_str(" { ");
                for (known, usual) in [
                    ("syntax", Some("\"*\"")),
                    ("inherits", Some("true")),
                    ("initial-value", None),
                ] {
                    let list = list.borrow();
                    let written = list.iter().find(|(name, _)| **name == *known);
                    if let Some(value) = written.map(|(_, value)| &**value).or(usual) {
                        let _ = write!(out, "{known}: {value}; ");
                    }
                }
                out.push('}');
            }
            RuleKind::FontFeatures(name, text) => {
                let _ = write!(out, "@font-feature-values {name} {{ {text} }}");
            }
            RuleKind::FontPalette(name, list) => {
                out.push_str("@font-palette-values ");
                write_name(&mut out, name.as_str());
                write_descriptors(&mut out, list);
            }
            RuleKind::PositionTry(name, block) => {
                out.push_str("@position-try ");
                write_name(&mut out, name.as_str());
                write_block(&mut out, block);
            }
            RuleKind::ViewTransition(list) => {
                out.push_str("@view-transition");
                write_descriptors(&mut out, list);
            }
            RuleKind::Function(function) => {
                out.push_str("@function ");
                write_name(&mut out, function.name.as_str());
                out.push_str("() { }");
            }
        }
        out
    }
}

/// Writes the name of keyframes, in quotes if it is a keyword.
fn write_keyframes_name(out: &mut String, name: Atom) {
    let word = crate::Word::find(name.as_str());
    let is_reserved = word.is_some_and(|word| {
        word.is_global() || matches!(word, crate::Word::NONE | crate::Word::DEFAULT)
    });
    if is_reserved || name.is_empty() {
        write_text(out, name.as_str());
    } else {
        write_name(out, name.as_str());
    }
}
