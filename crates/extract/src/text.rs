//! Visible text, close to what `innerText` gives.

use crate::look::{Display, Styles, for_children};
use dom::{Kind, NodeRef, name};

/// Collects text.
struct Writer<'s> {
    /// The text so far.
    out: String,
    /// Line ends wanted before the next text.
    breaks: usize,
    /// Whether a space is wanted before the next text.
    space: bool,
    /// Knows what is visible.
    styles: &'s dyn Styles,
}

impl Writer<'_> {
    /// Asks for at least `count` line ends before the next text.
    fn need(&mut self, count: usize) {
        self.space = false;
        if !self.out.is_empty() {
            self.breaks = self.breaks.max(count);
        }
    }

    /// Writes the wanted line ends.
    fn flush(&mut self) {
        for _ in 0..std::mem::take(&mut self.breaks) {
            self.out.push('\n');
        }
    }

    /// Adds text, with white space collapsed unless `preserve` is set.
    fn push(&mut self, text: &str, preserve: bool) {
        if preserve {
            if !text.is_empty() {
                self.flush();
                self.out.push_str(text);
            }
            return;
        }
        if text.starts_with(|c: char| c.is_ascii_whitespace()) {
            self.space = true;
        }
        for word in text.split_ascii_whitespace() {
            let at_start =
                self.breaks > 0 || self.out.is_empty() || self.out.ends_with(['\n', '\t']);
            if self.space && !at_start {
                self.out.push(' ');
            }
            self.flush();
            self.out.push_str(word);
            self.space = true;
        }
        self.space =
            text.ends_with(|c: char| c.is_ascii_whitespace()) || (self.space && text.is_empty());
    }

    /// Adds a node and what is below it.
    fn node(&mut self, node: NodeRef, visible: bool, preserve: bool) {
        if let Some(text) = node.as_text() {
            if visible {
                self.push(&text, preserve);
            }
            return;
        }
        if node.kind() != Kind::Element {
            for_children(node, &mut |child| self.node(child, visible, preserve));
            return;
        }
        let look = self.styles.look(node);
        if !look.is_shown() {
            return;
        }
        if node.is_html(name::br) {
            self.flush();
            self.out.push('\n');
            self.space = false;
            return;
        }
        let replaced = [
            name::select,
            name::textarea,
            name::iframe,
            name::video,
            name::audio,
            name::canvas,
            name::object,
        ];
        if replaced.iter().any(|local| node.is_html(*local)) {
            return;
        }
        let breaks = match look.display {
            Display::Block if node.is_html(name::p) => 2,
            Display::Block | Display::Table => 1,
            _ => 0,
        };
        if breaks > 0 {
            self.need(breaks);
        }
        let preserve = look.preserve || preserve;
        for_children(node, &mut |child| self.node(child, look.visible, preserve));
        if breaks > 0 {
            self.need(breaks);
        }
        let followed_by = |display| {
            std::iter::successors(node.next(), |node| node.next()).any(|node| {
                node.kind() == Kind::Element && self.styles.look(node).display == display
            })
        };
        match look.display {
            Display::Cell if followed_by(Display::Cell) => {
                self.flush();
                self.out.push('\t');
                self.space = false;
            }
            Display::Row => self.need(1),
            _ => {}
        }
    }
}

/// Returns the visible text of a node.
pub fn text(root: NodeRef, styles: &dyn Styles) -> String {
    let mut writer = Writer {
        out: String::new(),
        breaks: 0,
        space: false,
        styles,
    };
    writer.node(root, true, false);
    let end = writer.out.trim_end_matches(['\n', ' ']).len();
    writer.out.truncate(end);
    writer.out
}
