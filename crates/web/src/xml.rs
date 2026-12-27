//! Reading and writing XML.

use crate::web::Web;
use dom::{Atom, Attribute, Kind, Namespace, Node, NodeRef, Tree, name};
use gc::{Marker, Trace};
use html::Step;
use js::value::Result;
use std::ops::Range;
use std::rc::Rc;

/// Reports whether a character can start a name.
fn starts_name(c: char) -> bool {
    matches!(c, ':' | '_' | 'a'..='z' | 'A'..='Z' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}'
        | '\u{f8}'..='\u{2ff}' | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}'
        | '\u{200c}'..='\u{200d}' | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}'
        | '\u{3001}'..='\u{d7ff}' | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}'
        | '\u{10000}'..='\u{effff}')
}

/// Reports whether a character can be in a name.
fn is_in_name(c: char) -> bool {
    starts_name(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}'..='\u{2040}')
}

/// Reports whether a text is a name.
pub fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(starts_name) && chars.all(is_in_name)
}

/// Reports whether a character may be in a document.
fn is_allowed(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

/// Reads a source.
struct Reader<'s, 'w> {
    /// The engine.
    web: &'w Web,
    /// The source.
    text: &'s str,
    /// Where the next character is.
    at: usize,
    /// The document nodes belong to.
    document: NodeRef,
    /// Prefixes with the addresses they stand for, the innermost last.
    spaces: Vec<(Atom, Namespace)>,
    /// Entities the document declares.
    entities: Vec<(String, String)>,
    /// The elements that are open: where children go, where in the source the
    /// name is and how many prefixes were known before.
    open: Vec<(NodeRef, Range<usize>, usize)>,
    /// Text that was read but not added yet.
    pending: String,
    /// Whether the first element was read.
    has_root: bool,
    /// Whether to stop behind scripts.
    stops: bool,
    /// Elements that were added, if somebody wants to know.
    added: Vec<NodeRef>,
}

/// What is wrong with a source and where.
struct Problem(usize, String);

/// What reading gives.
type Read<T> = std::result::Result<T, Problem>;

impl<'s, 'w> Reader<'s, 'w> {
    /// Starts to read a source.
    fn new(web: &'w Web, document: NodeRef, text: &'s str) -> Reader<'s, 'w> {
        Reader {
            web,
            text,
            at: 0,
            document,
            spaces: Vec::new(),
            entities: Vec::new(),
            open: Vec::new(),
            pending: String::new(),
            has_root: false,
            stops: false,
            added: Vec::new(),
        }
    }

    /// Returns what was not read yet.
    fn rest(&self) -> &'s str {
        &self.text[self.at..]
    }

    /// Fails at the current place.
    fn fail<T>(&self, message: &str) -> Read<T> {
        Err(Problem(self.at, message.to_owned()))
    }

    /// Goes behind a text if it comes next.
    fn eat(&mut self, wanted: &str) -> bool {
        let found = self.rest().starts_with(wanted);
        if found {
            self.at += wanted.len();
        }
        found
    }

    /// Goes behind a text that must come next.
    fn expect(&mut self, wanted: &str) -> Read<()> {
        if self.eat(wanted) {
            return Ok(());
        }
        self.fail(&format!("expected '{wanted}'"))
    }

    /// Goes behind spaces. Returns whether there were any.
    fn space(&mut self) -> bool {
        let rest = self.rest();
        let trimmed = rest.trim_start_matches(['\t', '\n', '\r', ' ']);
        self.at += rest.len() - trimmed.len();
        rest.len() != trimmed.len()
    }

    /// Reads a name.
    fn name(&mut self) -> Read<&'s str> {
        let rest = self.rest();
        let end = rest.find(|c| !is_in_name(c)).unwrap_or(rest.len());
        let name = &rest[..end];
        if !name.chars().next().is_some_and(starts_name) {
            return self.fail("invalid element name");
        }
        self.at += end;
        Ok(name)
    }

    /// Reads up to a text and goes behind it.
    fn until(&mut self, end: &str) -> Read<&'s str> {
        let rest = self.rest();
        let Some(length) = rest.find(end) else {
            self.at = self.text.len();
            return self.fail(&format!("'{end}' is missing"));
        };
        let found = &rest[..length];
        if let Some(bad) = found.find(|c| !is_allowed(c)) {
            self.at += bad;
            return self.fail("a character is not allowed");
        }
        self.at += length + end.len();
        Ok(found)
    }

    /// Reads what follows an ampersand and adds what it stands for.
    fn reference(&mut self, out: &mut String, depth: u32) -> Read<()> {
        let start = self.at;
        let rest = self.rest();
        let Some(end) = rest.find(';') else {
            return self.fail("EntityRef: expecting ';'");
        };
        let name = &rest[..end];
        self.at += end + 1;
        let code = if let Some(hex) = name.strip_prefix("#x") {
            Some(u32::from_str_radix(hex, 16).ok())
        } else {
            name.strip_prefix('#').map(|digits| digits.parse().ok())
        };
        if let Some(code) = code {
            match code.and_then(char::from_u32).filter(|c| is_allowed(*c)) {
                Some(c) => out.push(c),
                None => return Err(Problem(start, "invalid character reference".to_owned())),
            }
            return Ok(());
        }
        let plain = match name {
            "lt" => "<",
            "gt" => ">",
            "amp" => "&",
            "quot" => "\"",
            "apos" => "'",
            _ => "",
        };
        if !plain.is_empty() {
            out.push_str(plain);
            return Ok(());
        }
        let known = self.entities.iter().find(|(known, _)| known == name);
        let Some((_, value)) = known.cloned() else {
            return Err(Problem(start, format!("Entity '{name}' not defined")));
        };
        if depth > 8 || out.len() > 1 << 20 {
            return Err(Problem(
                start,
                "Detected an entity reference loop".to_owned(),
            ));
        }
        let mut inner = Reader {
            entities: self.entities.clone(),
            ..Reader::new(self.web, self.document, &value)
        };
        while inner.at < value.len() {
            if inner.eat("&") {
                inner.reference(out, depth + 1)?;
            } else {
                let c = inner.rest().chars().next().unwrap_or(' ');
                out.push(c);
                inner.at += c.len_utf8();
            }
        }
        Ok(())
    }

    /// Reads a value in quotes.
    fn quoted(&mut self) -> Read<String> {
        let quote = match self.rest().chars().next() {
            Some(quote @ ('"' | '\'')) => quote,
            _ => return self.fail("AttValue: \" or ' expected"),
        };
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.rest().chars().next() else {
                return self.fail("AttValue: ' expected");
            };
            self.at += c.len_utf8();
            match c {
                '&' => self.reference(&mut out, 0)?,
                '<' => {
                    self.at -= 1;
                    return self.fail("Unescaped '<' not allowed in attributes values");
                }
                '\t' | '\n' | '\r' => out.push(' '),
                _ if c == quote => return Ok(out),
                _ if !is_allowed(c) => return self.fail("a character is not allowed"),
                _ => out.push(c),
            }
        }
    }

    /// Returns what a prefix stands for.
    fn space_for(&self, prefix: &str) -> Option<Namespace> {
        match prefix {
            "xml" => return Some(Namespace::Xml),
            "xmlns" => return Some(Namespace::Xmlns),
            _ => {}
        }
        let mut known = self.spaces.iter().rev();
        let found = known.find(|(known, _)| *known == *prefix);
        match found {
            Some((_, namespace)) => {
                Some(*namespace).filter(|found| prefix.is_empty() || *found != Namespace::None)
            }
            None => prefix.is_empty().then_some(Namespace::None),
        }
    }

    /// Reads a start tag behind its first character. Returns the element and
    /// whether it is complete.
    fn element(&mut self) -> Read<(NodeRef, bool)> {
        let start = self.at;
        let full = self.name()?;
        let mut raw: Vec<(&str, String)> = Vec::new();
        let is_empty = loop {
            let has_space = self.space();
            if self.eat("/>") {
                break true;
            }
            if self.eat(">") {
                break false;
            }
            if !has_space {
                return self.fail("attributes construct error");
            }
            let name = self.name()?;
            self.space();
            self.expect("=")?;
            self.space();
            let value = self.quoted()?;
            if raw.iter().any(|(known, _)| *known == name) {
                return self.fail(&format!("Attribute {name} redefined"));
            }
            raw.push((name, value));
        };
        for (name, value) in &raw {
            if *name == "xmlns" {
                self.spaces.push((Atom::EMPTY, Namespace::from_url(value)));
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                self.spaces
                    .push((Atom::new(prefix), Namespace::from_url(value)));
            }
        }
        let split = |name: &'s str| match name.split_once(':') {
            Some((prefix, local)) => (prefix, local),
            None => ("", name),
        };
        let mut attributes = Vec::with_capacity(raw.len());
        for (full, value) in raw {
            let (prefix, local) = split(full);
            let namespace = match prefix {
                "" if full == "xmlns" => Some(Namespace::Xmlns),
                "" => Some(Namespace::None),
                _ => self.space_for(prefix),
            };
            let Some(namespace) = namespace else {
                let message = format!("Namespace prefix {prefix} for {local} is not defined");
                return Err(Problem(start, message));
            };
            attributes.push(Attribute {
                namespace,
                prefix: Atom::new(prefix),
                local: Atom::new(local),
                value: value.into(),
            });
        }
        let (prefix, local) = split(full);
        let Some(namespace) = self.space_for(prefix) else {
            let message = format!("Namespace prefix {prefix} on {local} is not defined");
            return Err(Problem(start, message));
        };
        let is = attributes
            .iter()
            .find(|item| item.namespace == Namespace::None && item.local == name::is)
            .map_or(Atom::EMPTY, |item| Atom::new(&item.value));
        let node = self.web.create_element(
            self.document,
            namespace,
            Atom::new(prefix),
            Atom::new(local),
            is,
            false,
        );
        if let Some(element) = node.as_element() {
            element.init_attributes(attributes);
        }
        Ok((node, is_empty))
    }

    /// Reads a document type declaration behind `<!DOCTYPE`.
    fn doctype(&mut self) -> Read<NodeRef> {
        self.space();
        let name = self.name()?;
        self.space();
        let (mut public, mut system) = (String::new(), String::new());
        if self.eat("PUBLIC") {
            self.space();
            public = self.quoted()?;
            self.space();
            system = self.quoted()?;
        } else if self.eat("SYSTEM") {
            self.space();
            system = self.quoted()?;
        }
        self.space();
        if self.eat("[") {
            self.subset()?;
            self.space();
        }
        self.expect(">")?;
        if XHTML.contains(&public.as_str()) {
            self.entities.extend(html_entities());
        }
        let name = Atom::new(name);
        Ok(Node::doctype(
            &self.web.heap,
            self.document,
            name,
            public,
            system,
        ))
    }

    /// Reads the declarations inside of a document type declaration.
    fn subset(&mut self) -> Read<()> {
        loop {
            self.space();
            if self.eat("]") {
                return Ok(());
            }
            if self.eat("<!--") {
                self.until("-->")?;
            } else if self.eat("<!ENTITY") {
                self.space();
                let is_parameter = self.eat("%");
                self.space();
                let name = self.name()?.to_owned();
                self.space();
                let quote = self.rest().chars().next().unwrap_or(' ');
                if quote == '"' || quote == '\'' {
                    self.at += 1;
                    let end = if quote == '"' { "\"" } else { "'" };
                    let value = self.until(end)?.to_owned();
                    if !is_parameter && !self.entities.iter().any(|(known, _)| *known == name) {
                        self.entities.push((name, value));
                    }
                }
                self.until(">")?;
            } else if self.eat("<?") {
                self.until("?>")?;
            } else if self.eat("<!") || self.eat("%") {
                let end = if self.text[..self.at].ends_with('%') {
                    ";"
                } else {
                    ">"
                };
                self.until(end)?;
            } else {
                return self.fail("internal error: declaration expected");
            }
        }
    }

    /// Reads everything below a node, or up to the end of a script if it is to
    /// stop there. Returns that script.
    fn content(&mut self, top: NodeRef) -> Read<Option<NodeRef>> {
        let in_document = top.kind() == Kind::Document;
        loop {
            let parent = self.open.last().map_or(top, |open| open.0);
            if self.at >= self.text.len() || self.rest().starts_with('<') {
                if !self.pending.is_empty() {
                    let made = std::mem::take(&mut self.pending);
                    parent.append(Node::text(&self.web.heap, self.document, made));
                }
                if self.at >= self.text.len() {
                    break;
                }
                let start = self.at;
                if self.eat("</") {
                    let name = self.name()?;
                    self.space();
                    self.expect(">")?;
                    match self.open.pop() {
                        Some((node, known, spaces)) if self.text[known.clone()] == *name => {
                            self.spaces.truncate(spaces);
                            if self.stops && crate::script::is_script(node) {
                                return Ok(Some(node));
                            }
                        }
                        Some((_, known, _)) => {
                            let known = &self.text[known];
                            let message =
                                format!("Opening and ending tag mismatch: {known} and {name}");
                            return Err(Problem(start, message));
                        }
                        None => {
                            return Err(Problem(
                                start,
                                "Extra content at the end of the document".to_owned(),
                            ));
                        }
                    }
                } else if self.eat("<!--") {
                    let data = self.until("-->")?;
                    parent.append(Node::comment(&self.web.heap, self.document, data));
                } else if self.eat("<![CDATA[") {
                    if in_document && self.open.is_empty() {
                        return Err(Problem(
                            start,
                            "Start tag expected, '<' not found".to_owned(),
                        ));
                    }
                    let data = self.until("]]>")?;
                    parent.append(Node::cdata(&self.web.heap, self.document, data));
                } else if self.eat("<?") {
                    let name = self.name()?;
                    self.space();
                    let data = self.until("?>")?;
                    if name.eq_ignore_ascii_case("xml") {
                        if start != 0 {
                            let message = "XML or text declaration not at start of entity";
                            return Err(Problem(start, message.to_owned()));
                        }
                        continue;
                    }
                    let target = Atom::new(name);
                    parent.append(Node::instruction(
                        &self.web.heap,
                        self.document,
                        target,
                        data,
                    ));
                } else if in_document
                    && self.open.is_empty()
                    && !self.has_root
                    && self.eat("<!DOCTYPE")
                {
                    let doctype = self.doctype()?;
                    parent.append(doctype);
                } else {
                    self.at += 1;
                    if in_document && self.open.is_empty() && self.has_root {
                        let message = "Extra content at the end of the document";
                        return Err(Problem(start, message.to_owned()));
                    }
                    self.has_root = true;
                    let spaces = self.spaces.len();
                    let rest = self.rest();
                    let end = rest.find(|c| !is_in_name(c)).unwrap_or(rest.len());
                    let name = self.at..self.at + end;
                    let (node, is_empty) = self.element()?;
                    parent.append(node);
                    if self.stops {
                        self.added.push(node);
                    }
                    if is_empty {
                        self.spaces.truncate(spaces);
                        if self.stops && crate::script::is_script(node) {
                            return Ok(Some(node));
                        }
                    } else {
                        let inner = match node.as_element().and_then(|element| element.inner.get())
                        {
                            Some(inner) if node.is_html(name::template) => inner,
                            _ => node,
                        };
                        self.open.push((inner, name, spaces));
                    }
                }
                continue;
            }
            if in_document && self.open.is_empty() {
                if self.space() {
                    continue;
                }
                return self.fail(if self.has_root {
                    "Extra content at the end of the document"
                } else {
                    "Start tag expected, '<' not found"
                });
            }
            let c = self.rest().chars().next().unwrap_or(' ');
            if self.rest().starts_with("]]>") {
                return self.fail("Sequence ']]>' not allowed in content");
            }
            self.at += c.len_utf8();
            match c {
                '&' => {
                    let mut text = std::mem::take(&mut self.pending);
                    self.reference(&mut text, 0)?;
                    self.pending = text;
                }
                '\r' => {
                    self.eat("\n");
                    self.pending.push('\n');
                }
                _ if !is_allowed(c) => return self.fail("a character is not allowed"),
                _ => self.pending.push(c),
            }
        }
        if let Some((_, name, _)) = self.open.last() {
            let name = &self.text[name.clone()];
            return self.fail(&format!("Premature end of data in tag {name}"));
        }
        if in_document && !self.has_root {
            return self.fail("Document is empty");
        }
        Ok(None)
    }
}

/// Document types whose entities are those of HTML.
const XHTML: [&str; 8] = [
    "-//W3C//DTD XHTML 1.0 Transitional//EN",
    "-//W3C//DTD XHTML 1.1//EN",
    "-//W3C//DTD XHTML 1.0 Strict//EN",
    "-//W3C//DTD XHTML 1.0 Frameset//EN",
    "-//W3C//DTD XHTML Basic 1.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN",
    "-//W3C//DTD MathML 2.0//EN",
];

/// Returns the entities of HTML that end with a semicolon.
fn html_entities() -> impl Iterator<Item = (String, String)> {
    html::entities().map(|(name, value)| (name.to_owned(), value.to_owned()))
}

/// Fills a document from its source. What is wrong is shown in the document.
/// Returns whether nothing was.
pub fn parse_document(web: &Web, document: NodeRef, source: &str) -> bool {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut reader = Reader::new(web, document, source);
    let result = web.heap.pause(|| reader.content(document));
    let Err(problem) = result else {
        return true;
    };
    show_problem(web, document, source, problem);
    false
}

/// Reads a document nobody sees. Returns nothing if its source is not well
/// formed.
pub fn parse_quietly(web: &Web, source: &str) -> Option<NodeRef> {
    let url = crate::document::blank();
    let document = web.new_document(dom::Mode::Xml, url, "image/svg+xml");
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut reader = Reader::new(web, document, source);
    let result = web.heap.pause(|| reader.content(document));
    result.is_ok().then_some(document)
}

/// Shows in a document what is wrong with its source.
fn show_problem(web: &Web, document: NodeRef, source: &str, problem: Problem) {
    let Problem(at, message) = problem;
    let before = &source[..at.min(source.len())];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |line| line.chars().count())
        + 1;
    let heap = &web.heap;
    let namespace = Namespace::from_url("http://www.mozilla.org/newlayout/xml/parsererror.xml");
    let error = Node::element(
        heap,
        document,
        namespace,
        Atom::EMPTY,
        Atom::new("parsererror"),
    );
    let text = format!("error on line {line} at column {column}: {message}");
    error.append(Node::text(heap, document, text));
    while let Some(child) = document.first() {
        child.detach();
    }
    document.append(error);
}

/// Reads the XML of a document with stops behind scripts.
pub struct Parser {
    /// The source.
    source: Rc<str>,
    /// How far it was read.
    at: usize,
    /// Known prefixes.
    spaces: Vec<(Atom, Namespace)>,
    /// Known entities.
    entities: Vec<(String, String)>,
    /// Open elements.
    open: Vec<(NodeRef, Range<usize>, usize)>,
    /// Whether the first element was read.
    has_root: bool,
    /// Elements that were added and not asked for yet.
    added: Vec<NodeRef>,
}

unsafe impl Trace for Parser {
    fn trace(&self, marker: &mut Marker) {
        self.open.iter().for_each(|open| open.0.trace(marker));
        self.added.trace(marker);
    }
}

impl Parser {
    /// Prepares to read a source.
    pub fn new(source: &str) -> Parser {
        Parser {
            source: source.strip_prefix('\u{feff}').unwrap_or(source).into(),
            at: 0,
            spaces: Vec::new(),
            entities: Vec::new(),
            open: Vec::new(),
            has_root: false,
            added: Vec::new(),
        }
    }

    /// Returns the elements added since this was asked last.
    pub fn take_added(&mut self) -> Vec<NodeRef> {
        std::mem::take(&mut self.added)
    }

    /// Reads up to the end of the next script or of the source.
    pub fn run(&mut self, web: &Web, document: NodeRef) -> Step {
        let source = self.source.clone();
        let mut reader = Reader {
            at: self.at,
            spaces: std::mem::take(&mut self.spaces),
            entities: std::mem::take(&mut self.entities),
            open: std::mem::take(&mut self.open),
            has_root: self.has_root,
            stops: true,
            ..Reader::new(web, document, &source)
        };
        let result = web.heap.pause(|| reader.content(document));
        self.at = reader.at;
        self.has_root = reader.has_root;
        self.spaces = reader.spaces;
        self.entities = reader.entities;
        self.open = reader.open;
        self.added.append(&mut reader.added);
        match result {
            Ok(Some(script)) => Step::Script(script),
            Ok(None) => Step::Done,
            Err(problem) => {
                self.added.clear();
                show_problem(web, document, &source, problem);
                Step::Done
            }
        }
    }
}

/// Reads markup as if it was inside of an element.
///
/// # Errors
///
/// Fails when it is not well formed.
pub fn parse_fragment(web: &Web, context: NodeRef, source: &str) -> Result<NodeRef> {
    let fragment = Node::fragment(&web.heap, context.owner());
    let mut spaces = Vec::new();
    let around: Vec<NodeRef> = std::iter::once(context)
        .chain(context.ancestors())
        .collect();
    for node in around.iter().rev() {
        let Some(element) = node.as_element() else {
            continue;
        };
        spaces.push((element.prefix.get(), element.namespace));
        for attribute in &*element.attributes() {
            if attribute.namespace == Namespace::Xmlns {
                let prefix = if attribute.prefix.is_empty() {
                    Atom::EMPTY
                } else {
                    attribute.local
                };
                spaces.push((prefix, Namespace::from_url(&attribute.value)));
            }
        }
    }
    let mut reader = Reader {
        spaces,
        ..Reader::new(web, context.owner(), source)
    };
    match web.heap.pause(|| reader.content(fragment)) {
        Ok(_) => Ok(fragment),
        Err(Problem(_, message)) => Err(web.fail_dom("SyntaxError", &message)),
    }
}

/// Writes nodes as XML.
struct Writer {
    /// What was written.
    out: String,
    /// The number of the next prefix made up.
    next: u32,
    /// Whether to fail for what cannot be read again.
    is_strict: bool,
}

/// The namespaces that hold at a place.
#[derive(Clone, Default)]
struct Spaces {
    /// Prefixes with their addresses, the innermost last.
    prefixes: Vec<(String, String)>,
    /// The namespace without a prefix.
    default: String,
}

impl Spaces {
    /// Returns the prefix for an address, the wanted one if it fits.
    fn prefix_for(&self, url: &str, wanted: &str) -> Option<String> {
        let current = |prefix: &str| {
            let mut known = self.prefixes.iter().rev();
            known
                .find(|(known, _)| known == prefix)
                .map(|(_, url)| url.as_str())
        };
        if !wanted.is_empty() && current(wanted) == Some(url) {
            return Some(wanted.to_owned());
        }
        let mut known = self.prefixes.iter().rev();
        known
            .find(|(prefix, known)| known == url && current(prefix) == Some(url))
            .map(|(prefix, _)| prefix.clone())
    }
}

/// Adds a text with special characters replaced.
fn escape(out: &mut String, text: &str, in_attribute: bool) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            '\t' if in_attribute => out.push_str("&#9;"),
            '\n' if in_attribute => out.push_str("&#10;"),
            '\r' if in_attribute => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}

impl Writer {
    /// Writes a node with all below it. Returns nothing if it cannot be written.
    fn node(&mut self, node: NodeRef, spaces: &Spaces) -> Option<()> {
        let is_strict = self.is_strict;
        let check = |is_fine: bool| (is_fine || !is_strict).then_some(());
        match node.kind() {
            Kind::Element => return self.element(node, spaces),
            Kind::Document | Kind::Fragment | Kind::Shadow => {
                for child in node.children() {
                    self.node(child, spaces)?;
                }
            }
            Kind::Attr => {}
            Kind::Doctype => {
                let text = node.as_character()?;
                self.out.push_str("<!DOCTYPE ");
                self.out.push_str(text.name.as_str());
                if let Some(ids) = &text.identifiers {
                    let (public, system) = &**ids;
                    if !public.is_empty() {
                        self.out.push_str(&format!(" PUBLIC \"{public}\""));
                    } else if !system.is_empty() {
                        self.out.push_str(" SYSTEM");
                    }
                    if !system.is_empty() {
                        self.out.push_str(&format!(" \"{system}\""));
                    }
                }
                self.out.push('>');
            }
            _ => {
                let text = node.as_character()?;
                let data = text.data();
                match node.kind() {
                    Kind::Text => {
                        check(data.chars().all(is_allowed))?;
                        escape(&mut self.out, &data, false);
                    }
                    Kind::CData => self.out.push_str(&format!("<![CDATA[{data}]]>")),
                    Kind::Comment => {
                        check(!data.contains("--") && !data.ends_with('-'))?;
                        self.out.push_str(&format!("<!--{data}-->"));
                    }
                    _ => {
                        let target = text.name;
                        check(!data.contains("?>") && !target.as_str().contains(':'))?;
                        self.out.push_str(&format!("<?{target} {data}?>"));
                    }
                }
            }
        }
        Some(())
    }

    /// Writes an element.
    fn element(&mut self, node: NodeRef, outer: &Spaces) -> Option<()> {
        let element = node.as_element()?;
        if self.is_strict && !is_name(element.local.as_str()) {
            return None;
        }
        let mut spaces = outer.clone();
        let mut own_default = None;
        for attribute in &*element.attributes() {
            if attribute.namespace != Namespace::Xmlns {
                continue;
            }
            if attribute.prefix.is_empty() {
                own_default = Some(attribute.value.to_string());
            } else if *attribute.value != *Namespace::Xml.url() {
                let entry = (attribute.local.to_string(), attribute.value.to_string());
                spaces.prefixes.push(entry);
            }
        }
        let url = element.namespace.url();
        let mut declared: Vec<(String, String)> = Vec::new();
        let mut skips_default = false;
        let full = if outer.default == url {
            skips_default = own_default.is_some();
            if element.namespace == Namespace::Xml {
                format!("xml:{}", element.local)
            } else {
                element.local.to_string()
            }
        } else {
            let mut prefix = spaces.prefix_for(url, element.prefix.get().as_str());
            if element.prefix.get() == name::xmlns {
                prefix = Some("xmlns".to_owned());
            }
            if let Some(prefix) = prefix.filter(|_| !url.is_empty()) {
                if let Some(own) = &own_default
                    && *own != *Namespace::Xml.url()
                {
                    spaces.default = own.clone();
                }
                format!("{prefix}:{}", element.local)
            } else if element.namespace == Namespace::Xml {
                format!("xml:{}", element.local)
            } else if !element.prefix.get().is_empty() {
                let mut prefix = element.prefix.get().to_string();
                let is_taken = element.attributes().iter().any(|attribute| {
                    attribute.prefix == name::xmlns && attribute.local == element.prefix.get()
                });
                if is_taken {
                    prefix = format!("ns{}", self.next);
                    self.next += 1;
                }
                spaces.prefixes.push((prefix.clone(), url.to_owned()));
                declared.push((format!("xmlns:{prefix}"), url.to_owned()));
                if let Some(own) = &own_default {
                    spaces.default = own.clone();
                }
                format!("{prefix}:{}", element.local)
            } else {
                if own_default.as_deref() != Some(url) {
                    skips_default = true;
                    declared.push(("xmlns".to_owned(), url.to_owned()));
                }
                spaces.default = url.to_owned();
                element.local.to_string()
            }
        };
        self.out.push('<');
        self.out.push_str(&full);
        for (name, value) in declared {
            self.attribute(&name, &value);
        }
        let mut seen: Vec<(Namespace, Atom)> = Vec::new();
        for attribute in &*element.attributes() {
            if self.is_strict {
                let key = (attribute.namespace, attribute.local);
                if seen.contains(&key) || !is_name(attribute.local.as_str()) {
                    return None;
                }
                seen.push(key);
            }
            self.own_attribute(attribute, &mut spaces, skips_default)?;
        }
        let contents = match element.inner.get() {
            Some(inner) if node.is_html(name::template) => inner,
            _ => node,
        };
        let is_html = element.namespace == Namespace::Html;
        if contents.first().is_none() && !(is_html && !is_void(element.local)) {
            self.out.push_str(if is_html { " />" } else { "/>" });
            return Some(());
        }
        self.out.push('>');
        for child in contents.children() {
            self.node(child, &spaces)?;
        }
        self.out.push_str(&format!("</{full}>"));
        Some(())
    }

    /// Writes an attribute of an element, with a prefix that fits.
    fn own_attribute(
        &mut self,
        attribute: &Attribute,
        spaces: &mut Spaces,
        skips_default: bool,
    ) -> Option<()> {
        let url = attribute.namespace.url();
        let local = attribute.local.as_str();
        let name = match attribute.namespace {
            Namespace::None => local.to_owned(),
            Namespace::Xml => format!("xml:{local}"),
            Namespace::Xmlns if attribute.prefix.is_empty() => {
                if skips_default {
                    return Some(());
                }
                "xmlns".to_owned()
            }
            Namespace::Xmlns => {
                if *attribute.value == *Namespace::Xml.url() {
                    return Some(());
                }
                if self.is_strict && attribute.value.is_empty() {
                    return None;
                }
                format!("xmlns:{local}")
            }
            _ => {
                let prefix = match spaces.prefix_for(url, attribute.prefix.as_str()) {
                    Some(prefix) => prefix,
                    None => {
                        let wanted = attribute.prefix.to_string();
                        let is_taken = spaces.prefixes.iter().any(|(known, _)| *known == wanted);
                        let prefix = if wanted.is_empty() || is_taken {
                            self.next += 1;
                            format!("ns{}", self.next - 1)
                        } else {
                            wanted
                        };
                        spaces.prefixes.push((prefix.clone(), url.to_owned()));
                        self.attribute(&format!("xmlns:{prefix}"), url);
                        prefix
                    }
                };
                format!("{prefix}:{local}")
            }
        };
        if self.is_strict && !attribute.value.chars().all(is_allowed) {
            return None;
        }
        self.attribute(&name, &attribute.value);
        Some(())
    }

    /// Writes a name and value.
    fn attribute(&mut self, name: &str, value: &str) {
        self.out.push(' ');
        self.out.push_str(name);
        self.out.push_str("=\"");
        escape(&mut self.out, value, true);
        self.out.push('"');
    }
}

/// Reports whether an HTML element has no end tag.
fn is_void(local: Atom) -> bool {
    [
        name::area,
        name::base,
        name::basefont,
        name::bgsound,
        name::br,
        name::col,
        name::embed,
        name::frame,
        name::hr,
        name::img,
        name::input,
        name::keygen,
        name::link,
        name::menuitem,
        name::meta,
        name::param,
        name::source,
        name::track,
        name::wbr,
    ]
    .contains(&local)
}

/// Returns a node as XML, or only what is inside of it.
///
/// # Errors
///
/// Fails when `is_strict` is set and the result could not be read again.
pub fn write(web: &Web, node: NodeRef, outer: bool, is_strict: bool) -> Result<String> {
    let mut writer = Writer {
        out: String::new(),
        next: 1,
        is_strict,
    };
    let spaces = Spaces {
        prefixes: vec![("xml".to_owned(), Namespace::Xml.url().to_owned())],
        default: String::new(),
    };
    let result = if outer {
        writer.node(node, &spaces)
    } else {
        let contents = match node.as_element().and_then(|element| element.inner.get()) {
            Some(inner) if node.is_html(name::template) => inner,
            _ => node,
        };
        let mut children = contents.children();
        children.try_for_each(|child| writer.node(child, &spaces))
    };
    match result {
        Some(()) => Ok(writer.out),
        None => {
            let message = "The node cannot be written as well-formed XML";
            Err(web.fail_dom("InvalidStateError", message))
        }
    }
}
