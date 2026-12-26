//! GitHub Flavored Markdown.

use crate::look::{Display, Styles, attribute, for_children, visit};
use crate::table::is_layout;
use crate::{Options, Resolver, line_of, main_content};
use dom::{Atom, Kind, Namespace, NodeRef, name};

/// The space between two blocks.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    /// The next line follows directly.
    Line,
    /// An empty line comes first.
    Blank,
}

/// What stands in front of the lines of a quote or list item.
struct Level {
    /// In front of the first line, until it is written.
    first: Option<String>,
    /// In front of the other lines.
    rest: String,
}

/// Formatting around text. It is written once text comes.
struct Mark {
    /// What is written before the text.
    open: &'static str,
    /// What is written after it.
    close: String,
    /// Whether `open` was written.
    written: bool,
    /// Whether it is over, because a link cannot go on in another block.
    spent: bool,
}

/// Writes Markdown.
struct Writer<'s> {
    /// Finished lines.
    out: String,
    /// Quotes and list items around the current block.
    levels: Vec<Level>,
    /// The space wanted before the next block.
    gap: Gap,
    /// The paragraph being written.
    line: String,
    /// Whether a space is wanted before the next text of the paragraph.
    space: bool,
    /// Formatting around the next text.
    marks: Vec<Mark>,
    /// Number of links around the next text.
    in_link: usize,
    /// Whether the text goes into a table cell.
    in_cell: bool,
    /// Knows what is visible.
    styles: &'s dyn Styles,
    /// Resolves addresses.
    resolver: &'s Resolver,
    /// What to write.
    options: &'s Options,
}

/// Returns the Markdown of what is below `root`, with a line end after it
/// unless it is empty.
pub fn markdown(root: NodeRef, styles: &dyn Styles, options: &Options) -> String {
    let resolver = Resolver::new(root, options.url.as_ref());
    let root = if options.main_only {
        main_content(root, styles).unwrap_or(root)
    } else {
        root
    };
    let mut writer = Writer::new(styles, &resolver, options);
    writer.node(root);
    writer.end_paragraph();
    if !writer.out.is_empty() {
        writer.out.push('\n');
    }
    writer.out
}

/// Returns the longest run of a character in a text.
fn longest_run(text: &str, wanted: char) -> usize {
    text.split(|c| c != wanted).map(str::len).max().unwrap_or(0)
}

/// Writes an address so that it fits between parentheses.
fn push_address(out: &mut String, address: &str) {
    let (mut depth, mut balanced) = (0i32, true);
    for c in address.chars() {
        depth += i32::from(c == '(') - i32::from(c == ')');
        balanced &= depth >= 0;
    }
    let escape = !balanced || depth != 0;
    for c in address.chars() {
        match c {
            '(' if escape => out.push_str("%28"),
            ')' if escape => out.push_str("%29"),
            ' ' => out.push_str("%20"),
            '\n' | '\r' | '\t' => {}
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            c => out.push(c),
        }
    }
}

/// Reports whether text after `&` would be read as a character reference.
fn is_reference(rest: &str) -> bool {
    let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '#');
    matches!(end, Some(end) if end > 0 && rest[end..].starts_with(';'))
}

/// Puts a backslash before the start of a line that would begin a heading,
/// list, quote or rule.
fn escape_start(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let ends_at = |at: usize| matches!(bytes.get(at), None | Some(b' '));
    match bytes.first()? {
        b'#' => {
            let count = bytes.iter().take_while(|byte| **byte == b'#').count();
            (count <= 6 && ends_at(count)).then_some(0)
        }
        b'+' | b'-' if ends_at(1) => Some(0),
        b'-' | b'=' if line.trim_end().bytes().all(|byte| byte == bytes[0]) => Some(0),
        b'>' => Some(0),
        b'0'..=b'9' => {
            let count = bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            let marker = matches!(bytes.get(count), Some(b'.' | b')')) && ends_at(count + 1);
            (count <= 9 && marker).then_some(count)
        }
        _ => None,
    }
}

impl<'s> Writer<'s> {
    /// Creates a writer without output.
    fn new(styles: &'s dyn Styles, resolver: &'s Resolver, options: &'s Options) -> Self {
        Writer {
            out: String::new(),
            levels: Vec::new(),
            gap: Gap::Line,
            line: String::new(),
            space: false,
            marks: Vec::new(),
            in_link: 0,
            in_cell: false,
            styles,
            resolver,
            options,
        }
    }

    /// Writes the prefixes of a line.
    fn start_line(&mut self) {
        for level in &mut self.levels {
            match level.first.take() {
                Some(first) => self.out.push_str(&first),
                None => self.out.push_str(&level.rest),
            }
        }
    }

    /// Writes the space before a block.
    fn start_block(&mut self) {
        if !self.out.is_empty() {
            self.out.push('\n');
            if self.gap == Gap::Blank {
                let known = self.levels.iter().take_while(|level| level.first.is_none());
                for level in known {
                    self.out.push_str(&level.rest);
                }
                self.out.truncate(self.out.trim_end_matches(' ').len());
                self.out.push('\n');
            }
        }
        self.gap = Gap::Line;
    }

    /// Writes a block of lines, each with its prefixes.
    fn block(&mut self, text: &str) {
        self.start_block();
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.out.push('\n');
            }
            self.start_line();
            self.out.push_str(line);
            if line.is_empty() {
                self.out.truncate(self.out.trim_end_matches(' ').len());
            }
        }
    }

    /// Asks for at least this space before the next block. The first block of
    /// an item or quote starts on the line of its marker.
    fn need(&mut self, gap: Gap) {
        if self.levels.last().is_none_or(|level| level.first.is_none()) {
            self.gap = self.gap.max(gap);
        }
    }

    /// Closes formatting that was written, the innermost first. With `spend`,
    /// links do not go on afterwards.
    fn close_marks(&mut self, from: usize, spend: bool) {
        for mark in self.marks[from..].iter_mut().rev() {
            if mark.written {
                self.line.push_str(&mark.close);
                mark.written = false;
                mark.spent |= spend && mark.open == "[";
            }
        }
    }

    /// Ends the current paragraph and returns it, if it has text.
    fn take_paragraph(&mut self) -> Option<String> {
        self.close_marks(0, true);
        self.space = false;
        let mut line = std::mem::take(&mut self.line);
        line.truncate(line.trim_end_matches([' ', '\n']).len());
        (!line.is_empty()).then_some(line)
    }

    /// Writes the current paragraph.
    fn end_paragraph(&mut self) {
        if let Some(line) = self.take_paragraph() {
            self.block(&line);
        }
    }

    /// Writes what is due before text of the paragraph.
    fn before_text(&mut self) {
        if self.space && !self.line.is_empty() && !self.line.ends_with('\n') {
            self.line.push(' ');
        }
        self.space = false;
        for mark in &mut self.marks {
            if !mark.written && !mark.spent {
                mark.written = true;
                self.line.push_str(mark.open);
            }
        }
    }

    /// Adds Markdown to the paragraph as it is.
    fn push_raw(&mut self, text: &str) {
        self.before_text();
        self.line.push_str(text);
    }

    /// Adds text to the paragraph with white space collapsed.
    fn push_text(&mut self, text: &str) {
        let mut rest = text;
        while let Some(start) = rest.find(|c: char| !c.is_ascii_whitespace()) {
            self.space |= start > 0;
            rest = &rest[start..];
            let end = rest
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(rest.len());
            let at_start = self.line.is_empty() || self.line.ends_with('\n');
            self.before_text();
            let from = self.line.len();
            self.push_word(&rest[..end], &rest[end..]);
            if at_start {
                let after = &rest[end..];
                let line = format!(
                    "{}{}",
                    &self.line[from..],
                    if after.is_empty() { "" } else { " " }
                );
                if let Some(at) = escape_start(&line) {
                    self.line.insert(from + at, '\\');
                }
            }
            rest = &rest[end..];
        }
        self.space |= !rest.is_empty();
    }

    /// Adds a word with backslashes where it would be read as formatting.
    fn push_word(&mut self, word: &str, after: &str) {
        let mut previous = self.line.chars().next_back().unwrap_or(' ');
        for (at, c) in word.char_indices() {
            let rest = &word[at + c.len_utf8()..];
            let next = rest
                .chars()
                .next()
                .unwrap_or(if after.is_empty() { 'x' } else { ' ' });
            let escape = match c {
                '*' | '`' => true,
                '\\' => next.is_ascii_punctuation(),
                '_' => !(previous.is_alphanumeric() && next.is_alphanumeric()),
                '~' => previous == '~' || next == '~' || previous.is_alphanumeric(),
                '[' | ']' => {
                    self.in_link > 0
                        || (c == ']' && matches!(next, '(' | '[' | ':'))
                        || (c == '[' && (rest.contains("](") || next == '^'))
                }
                '<' => next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'),
                '&' => is_reference(rest),
                '|' => self.in_cell,
                _ => false,
            };
            if escape {
                self.line.push('\\');
            }
            self.line.push(c);
            previous = c;
        }
    }

    /// Writes all children of a node.
    fn children(&mut self, node: NodeRef) {
        for_children(node, &mut |child| self.node(child));
    }

    /// Writes the children of a node with formatting around them.
    fn marked(&mut self, node: NodeRef, open: &'static str, close: String) {
        let depth = self.marks.len();
        self.marks.push(Mark {
            open,
            close,
            written: false,
            spent: false,
        });
        self.children(node);
        self.close_marks(depth, false);
        self.marks.truncate(depth);
    }

    /// Writes the children of a node as one line and returns it.
    fn inline(&mut self, node: NodeRef) -> String {
        let mut writer = Writer::new(self.styles, self.resolver, self.options);
        writer.in_cell = self.in_cell;
        writer.children(node);
        writer.end_paragraph();
        writer.out
    }

    /// Writes a node.
    fn node(&mut self, node: NodeRef) {
        if let Some(text) = node.as_text() {
            self.push_text(&text);
            return;
        }
        let Some(element) = node.as_element() else {
            self.children(node);
            return;
        };
        let look = self.styles.look(node);
        if !look.is_shown() {
            return;
        }
        if element.namespace != Namespace::Html {
            return;
        }
        if !look.visible && !look.is_block() {
            return;
        }
        match look.display {
            Display::Table if element.local == name::table => self.table(node),
            Display::Row | Display::Cell => {
                self.space = true;
                self.children(node);
                self.space = true;
                if look.display == Display::Row {
                    self.end_paragraph();
                    self.need(Gap::Blank);
                }
            }
            _ if look.is_block() => {
                self.end_paragraph();
                self.block_element(node, element.local);
                self.end_paragraph();
            }
            _ => self.inline_element(node, element.local),
        }
    }

    /// Writes an element on lines of its own.
    fn block_element(&mut self, node: NodeRef, local: Atom) {
        match local {
            name::h1 | name::h2 | name::h3 | name::h4 | name::h5 | name::h6 => {
                self.need(Gap::Blank);
                let level = usize::from(local.as_str().as_bytes()[1] - b'0');
                self.heading(node, level);
            }
            name::hr => {
                self.need(Gap::Blank);
                self.block("---");
            }
            name::pre | name::listing | name::plaintext | name::xmp => {
                self.need(Gap::Blank);
                self.code_block(node);
            }
            name::blockquote => {
                self.need(Gap::Blank);
                self.levels.push(Level {
                    first: Some("> ".into()),
                    rest: "> ".into(),
                });
                self.nested(node);
            }
            name::ul | name::ol | name::menu | name::dir => {
                let nested = self.levels.iter().any(|level| !level.rest.starts_with('>'));
                let gap = if nested { Gap::Line } else { Gap::Blank };
                self.need(gap);
                self.list(node, local == name::ol);
                self.need(gap);
                return;
            }
            name::li => {
                self.item(node, "- ");
                return;
            }
            name::dt | name::summary | name::legend => {
                self.need(Gap::Blank);
                self.marked(node, "**", "**".into());
            }
            name::figcaption | name::caption => {
                self.need(Gap::Blank);
                self.marked(node, "*", "*".into());
            }
            _ => {
                self.need(Gap::Blank);
                self.children(node);
            }
        }
        self.end_paragraph();
        self.need(Gap::Blank);
    }

    /// Writes the children of a node inside the innermost level and ends it.
    fn nested(&mut self, node: NodeRef) {
        let marks = std::mem::take(&mut self.marks);
        self.children(node);
        self.end_paragraph();
        self.marks = marks;
        self.levels.pop();
    }

    /// Writes a heading.
    fn heading(&mut self, node: NodeRef, level: usize) {
        self.children(node);
        if let Some(line) = self.take_paragraph() {
            let line = line.replace("  \n", " ").replace('\n', " ");
            self.block(&format!("{} {line}", "#".repeat(level)));
        }
    }

    /// Writes a list.
    fn list(&mut self, node: NodeRef, ordered: bool) {
        let reversed = ordered && !attribute(node, name::reversed).is_empty();
        let start = attribute(node, name::start).trim().parse().ok();
        let mut number: i64 = start.unwrap_or(1).max(0);
        for_children(node, &mut |child| {
            if !child.is_html(name::li) {
                self.node(child);
                return;
            }
            if !self.styles.look(child).is_shown() {
                return;
            }
            self.end_paragraph();
            if let Ok(value) = attribute(child, name::value).trim().parse() {
                number = value;
            }
            if ordered {
                self.item(child, &format!("{number}. "));
                number = if reversed { number - 1 } else { number + 1 };
            } else {
                self.item(child, "- ");
            }
        });
        self.end_paragraph();
    }

    /// Writes a list item.
    fn item(&mut self, node: NodeRef, marker: &str) {
        self.end_paragraph();
        self.levels.push(Level {
            first: Some(marker.to_owned()),
            rest: " ".repeat(marker.len()),
        });
        let marks = std::mem::take(&mut self.marks);
        self.children(node);
        self.end_paragraph();
        self.marks = marks;
        if self
            .levels
            .last()
            .is_some_and(|level| level.first.is_some())
        {
            self.block("");
            self.out.truncate(self.out.trim_end_matches(' ').len());
        }
        self.levels.pop();
        self.gap = Gap::Line;
    }

    /// Writes preformatted text.
    fn code_block(&mut self, node: NodeRef) {
        let mut text = String::new();
        let mut language = String::new();
        visit(node, &mut |node| {
            if let Some(data) = node.as_text() {
                text.push_str(&data);
            }
            if node.is_html(name::br) {
                text.push('\n');
            }
            if language.is_empty() && node.kind() == Kind::Element {
                let classes = attribute(node, name::class);
                let found = classes.split_ascii_whitespace().find_map(|class| {
                    class
                        .strip_prefix("language-")
                        .or_else(|| class.strip_prefix("lang-"))
                });
                language = found.unwrap_or_default().to_owned();
            }
            self.styles.look(node).is_shown()
        });
        let text = text.trim_end_matches('\n');
        if text.trim().is_empty() {
            return;
        }
        let fence = "`".repeat((longest_run(text, '`') + 1).max(3));
        if language == "none" || language.contains('`') {
            language.clear();
        }
        self.block(&format!("{fence}{language}\n{text}\n{fence}"));
    }

    /// Writes an element within a line.
    fn inline_element(&mut self, node: NodeRef, local: Atom) {
        match local {
            name::b | name::strong => self.emphasis(node, "**"),
            name::i | name::em | name::cite | name::dfn | name::var => self.emphasis(node, "*"),
            name::s | name::del | name::strike => self.emphasis(node, "~~"),
            name::sub => self.marked(node, "<sub>", "</sub>".into()),
            name::sup => self.marked(node, "<sup>", "</sup>".into()),
            name::kbd => self.marked(node, "<kbd>", "</kbd>".into()),
            name::q => self.marked(node, "“", "”".into()),
            name::code | name::samp | name::tt => self.code(node),
            name::a => self.link(node),
            name::img => self.image(node),
            name::br => {
                self.space = false;
                if !self.line.is_empty() {
                    self.line.push_str("  \n");
                }
            }
            name::input => self.input(node),
            name::iframe | name::video | name::audio => self.media(node, local),
            name::select | name::textarea | name::canvas | name::object | name::wbr => {}
            _ => self.children(node),
        }
    }

    /// Writes emphasized text, unless the same emphasis is around it already.
    fn emphasis(&mut self, node: NodeRef, mark: &'static str) {
        if self.marks.iter().any(|other| other.open == mark) {
            self.children(node);
        } else {
            self.marked(node, mark, mark.to_owned());
        }
    }

    /// Writes code within a line.
    fn code(&mut self, node: NodeRef) {
        let raw = node.text_content();
        let mut text = String::new();
        crate::push_collapsed(&mut text, &raw);
        let text = text.trim_end();
        self.space |= raw.starts_with(|c: char| c.is_ascii_whitespace());
        if !text.is_empty() {
            let run = longest_run(text, '`');
            let fence = "`".repeat(run + 1);
            let pad = if text.starts_with('`') || text.ends_with('`') {
                " "
            } else {
                ""
            };
            let text = if self.in_cell {
                text.replace('|', "\\|")
            } else {
                text.to_owned()
            };
            self.push_raw(&format!("{fence}{pad}{text}{pad}{fence}"));
        }
        self.space |= raw.ends_with(|c: char| c.is_ascii_whitespace());
    }

    /// Writes a link.
    fn link(&mut self, node: NodeRef) {
        let href = attribute(node, name::href);
        let href = href.trim();
        let script = href
            .get(..11)
            .is_some_and(|start| start.eq_ignore_ascii_case("javascript:"));
        if href.is_empty() || script || !self.options.links || self.in_link > 0 {
            self.children(node);
            return;
        }
        let mut close = "](".to_owned();
        push_address(&mut close, &self.resolver.resolve(href));
        let title = attribute(node, name::title);
        if !title.trim().is_empty() {
            close.push_str(" \"");
            crate::push_collapsed(
                &mut close,
                &title.replace('\\', "\\\\").replace('"', "\\\""),
            );
            close.push('"');
        }
        close.push(')');
        self.in_link += 1;
        self.marked(node, "[", close);
        self.in_link -= 1;
    }

    /// Writes an image.
    fn image(&mut self, node: NodeRef) {
        if !self.options.images {
            return;
        }
        let mut alt = String::new();
        let raw = attribute(node, name::alt);
        crate::push_collapsed(&mut alt, &raw.replace('[', "\\[").replace(']', "\\]"));
        let mut address = attribute(node, name::src);
        if address.trim().is_empty() {
            let set = attribute(node, name::srcset);
            address = set.split_ascii_whitespace().next().unwrap_or("").to_owned();
        }
        let is_data = address
            .trim_start()
            .get(..5)
            .is_some_and(|start| start.eq_ignore_ascii_case("data:"));
        if (is_data || address.trim().is_empty()) && alt.trim().is_empty() {
            return;
        }
        let mut out = format!("![{}](", alt.trim());
        if !is_data && !address.trim().is_empty() {
            push_address(&mut out, &self.resolver.resolve(&address));
        }
        out.push(')');
        self.push_raw(&out);
    }

    /// Writes a check box that starts a list item.
    fn input(&mut self, node: NodeRef) {
        let is_box = attribute(node, name::type_).eq_ignore_ascii_case("checkbox");
        let starts = self.line.is_empty()
            && self
                .levels
                .last()
                .is_some_and(|level| level.first.is_some());
        if is_box && starts {
            let checked = node
                .as_element()
                .is_some_and(|element| element.has_attribute(name::checked));
            self.push_raw(if checked { "[x]" } else { "[ ]" });
            self.space = true;
        }
    }

    /// Writes a link to something that plays or is embedded.
    fn media(&mut self, node: NodeRef, local: Atom) {
        let mut address = attribute(node, name::src);
        if address.is_empty() {
            let source = node.children().find(|child| child.is_html(name::source));
            address = source.map_or(address, |source| attribute(source, name::src));
        }
        let address = address.trim();
        if address.is_empty() || address.starts_with("about:") || !self.options.links {
            return;
        }
        let title = attribute(node, name::title);
        let label = match local {
            _ if !title.trim().is_empty() => title.trim(),
            name::video => "Video",
            name::audio => "Audio",
            _ => "Embedded content",
        };
        let mut out = format!("[{}](", label.replace('[', "\\[").replace(']', "\\]"));
        push_address(&mut out, &self.resolver.resolve(address));
        out.push(')');
        self.space = true;
        self.push_raw(&out);
        self.space = true;
    }

    /// Writes a table, or the contents of one that only arranges the page.
    fn table(&mut self, node: NodeRef) {
        self.end_paragraph();
        self.need(Gap::Blank);
        if is_layout(node, self.styles) || self.in_cell {
            self.children(node);
            self.end_paragraph();
            self.need(Gap::Blank);
            return;
        }
        if let Some(caption) = node.children().find(|child| child.is_html(name::caption)) {
            self.node(caption);
            self.end_paragraph();
            self.need(Gap::Blank);
        }
        let was_in_cell = std::mem::replace(&mut self.in_cell, true);
        let grid = crate::table::grid(node, self.styles, &mut |cell| {
            let text = self.inline(cell);
            text.replace("  \n", "<br>")
                .replace("\n\n", "<br>")
                .replace('\n', "<br>")
        });
        self.in_cell = was_in_cell;
        let width = grid.rows.first().map_or(0, Vec::len);
        if width == 0 || grid.rows.iter().flatten().all(String::is_empty) {
            return;
        }
        let mut lines = String::new();
        let mut push = |cells: &[String]| {
            lines.push('|');
            for cell in cells {
                if !cell.is_empty() {
                    lines.push(' ');
                    lines.push_str(cell);
                }
                lines.push_str(" |");
            }
            lines.push('\n');
        };
        let empty = vec![String::new(); width];
        let rule = vec!["---".to_owned(); width];
        let (head, body) = if grid.has_header {
            grid.rows.split_at(1)
        } else {
            (&grid.rows[..0], &grid.rows[..])
        };
        push(head.first().unwrap_or(&empty));
        push(&rule);
        for row in body {
            push(row);
        }
        self.block(lines.trim_end_matches('\n'));
        self.need(Gap::Blank);
    }
}

/// Returns the title of a document, for callers that show one line.
pub(crate) fn title(document: NodeRef, styles: &dyn Styles) -> String {
    let mut found = String::new();
    visit(document, &mut |node| {
        if found.is_empty() && node.is_html(name::title) {
            crate::push_collapsed(&mut found, &node.text_content());
        }
        found.is_empty()
    });
    if found.is_empty() {
        visit(document, &mut |node| {
            if found.is_empty() && node.is_html(name::h1) {
                found = line_of(node, styles);
            }
            found.is_empty()
        });
    }
    found.truncate(found.trim_end().len());
    found
}
