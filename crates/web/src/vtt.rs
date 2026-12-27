//! WebVTT: reading files of cues and turning the text of a cue into nodes.

use crate::web::Web;
use dom::{Atom, Namespace, Node, NodeRef, Tree, name};

/// A cue as it is written.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    /// Its name.
    pub id: String,
    /// When it begins, in seconds.
    pub start: f64,
    /// When it ends.
    pub end: f64,
    /// Whether playback stops where it ends.
    pub pause_on_exit: bool,
    /// The writing direction: nothing, `rl` or `lr`.
    pub vertical: String,
    /// Whether the line is a number of lines and not a percentage.
    pub snap_to_lines: bool,
    /// The line, or nothing for `auto`.
    pub line: Option<f64>,
    /// How the box is put on the line.
    pub line_align: String,
    /// The position along the line, or nothing for `auto`.
    pub position: Option<f64>,
    /// How the box is put there.
    pub position_align: String,
    /// The size of the box in percent.
    pub size: f64,
    /// How the text is aligned.
    pub align: String,
    /// The text.
    pub text: String,
}

impl Cue {
    /// Makes a cue with the settings all have that say nothing else.
    pub fn new(start: f64, end: f64, text: String) -> Cue {
        Cue {
            id: String::new(),
            start,
            end,
            pause_on_exit: false,
            vertical: String::new(),
            snap_to_lines: true,
            line: None,
            line_align: "start".to_owned(),
            position: None,
            position_align: "auto".to_owned(),
            size: 100.0,
            align: "center".to_owned(),
            text,
        }
    }
}

/// Reads a file of cues. Returns nothing if it is no WebVTT file.
pub fn parse(source: &str) -> Option<Vec<Cue>> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let source = source
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "\u{fffd}");
    let lines: Vec<&str> = source.split('\n').collect();
    let rest = lines.first()?.strip_prefix("WEBVTT")?;
    if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let is_text = |line: &&str| !line.is_empty() && !line.contains("-->");
    let mut at = 1;
    while lines.get(at).is_some_and(is_text) {
        at += 1;
    }
    let mut cues = Vec::new();
    while let Some(line) = lines.get(at) {
        if line.is_empty() {
            at += 1;
            continue;
        }
        let mut id = "";
        if !line.contains("-->") {
            if !lines.get(at + 1).is_some_and(|next| next.contains("-->")) {
                while lines.get(at).is_some_and(is_text) {
                    at += 1;
                }
                continue;
            }
            id = line;
            at += 1;
        }
        let cue = read_timing(lines[at]);
        at += 1;
        let start = at;
        while lines.get(at).is_some_and(is_text) {
            at += 1;
        }
        if let Some(mut cue) = cue {
            id.clone_into(&mut cue.id);
            cue.text = lines[start..at].join("\n");
            cues.push(cue);
        }
    }
    Some(cues)
}

/// Takes the digits at the start of a text. Returns their number and how many
/// there were.
fn digits(text: &mut &str) -> Option<(f64, usize)> {
    let count = text.bytes().take_while(u8::is_ascii_digit).count();
    let number = text[..count].parse().ok()?;
    *text = &text[count..];
    Some((number, count))
}

/// Takes a number of a fixed count of digits after a mark.
fn part(text: &mut &str, mark: char, count: usize) -> Option<f64> {
    *text = text.strip_prefix(mark)?;
    let (number, found) = digits(text)?;
    (found == count).then_some(number)
}

/// Takes a time such as `01:02.000` from the start of a text.
fn timestamp(text: &mut &str) -> Option<f64> {
    let (first, count) = digits(text)?;
    let has_hours = count != 2 || first > 59.0;
    let second = part(text, ':', 2)?;
    let (hours, minutes, seconds) = if has_hours || text.starts_with(':') {
        (first, second, part(text, ':', 2)?)
    } else {
        (0.0, first, second)
    };
    let thousandths = part(text, '.', 3)?;
    (minutes <= 59.0 && seconds <= 59.0)
        .then(|| hours * 3600.0 + minutes * 60.0 + seconds + thousandths / 1000.0)
}

/// Reads the line with the times and settings of a cue.
fn read_timing(line: &str) -> Option<Cue> {
    let space = [' ', '\t', '\x0c'];
    let mut rest = line.trim_start_matches(space);
    let start = timestamp(&mut rest)?;
    rest = rest.trim_start_matches(space).strip_prefix("-->")?;
    rest = rest.trim_start_matches(space);
    let end = timestamp(&mut rest)?;
    let mut cue = Cue::new(start, end, String::new());
    for setting in rest.split_ascii_whitespace() {
        read_setting(&mut cue, setting);
    }
    Some(cue)
}

/// Reads a percentage between 0 and 100.
fn percentage(text: &str) -> Option<f64> {
    let number = text.strip_suffix('%')?;
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    let is_plain = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !is_plain(whole) || !is_plain(fraction) {
        return None;
    }
    let value: f64 = number.parse().ok()?;
    (value <= 100.0).then_some(value)
}

/// Follows one setting of a cue. Wrong ones change nothing.
fn read_setting(cue: &mut Cue, setting: &str) {
    let Some((key, value)) = setting.split_once(':') else {
        return;
    };
    let (main, align) = match value.split_once(',') {
        Some((main, align)) => (main, Some(align)),
        None => (value, None),
    };
    match key {
        "vertical" if ["rl", "lr"].contains(&value) => value.clone_into(&mut cue.vertical),
        "line" => {
            if align.is_some_and(|align| !["start", "center", "end"].contains(&align)) {
                return;
            }
            if main.ends_with('%') {
                let Some(line) = percentage(main) else { return };
                cue.line = Some(line);
                cue.snap_to_lines = false;
            } else {
                let number = main.strip_prefix('-').unwrap_or(main);
                if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                    return;
                }
                cue.line = main.parse().ok();
                cue.snap_to_lines = true;
            }
            if let Some(align) = align {
                align.clone_into(&mut cue.line_align);
            }
        }
        "position" => {
            if align.is_some_and(|align| !["line-left", "center", "line-right"].contains(&align)) {
                return;
            }
            let Some(position) = percentage(main) else {
                return;
            };
            cue.position = Some(position);
            if let Some(align) = align {
                align.clone_into(&mut cue.position_align);
            }
        }
        "size" => {
            if let Some(size) = percentage(value) {
                cue.size = size;
            }
        }
        "align" if ["start", "center", "end", "left", "right"].contains(&value) => {
            value.clone_into(&mut cue.align);
        }
        _ => {}
    }
}

/// Replaces references to characters.
fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let found = rest
            .find(';')
            .filter(|end| *end <= 10)
            .and_then(|end| Some((named(&rest[1..end])?, end)));
        match found {
            Some((character, end)) => {
                out.push(character);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Returns the character a reference stands for.
fn named(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "lrm" => '\u{200e}',
        "rlm" => '\u{200f}',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

impl Web {
    /// Turns the text of a cue into a fragment of a document.
    pub fn cue_fragment(&self, document: NodeRef, text: &str) -> NodeRef {
        let fragment = Node::fragment(&self.heap, document);
        let mut open: Vec<(&str, NodeRef)> = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let parent = open.last().map_or(fragment, |own| own.1);
            let Some(tag) = rest.strip_prefix('<') else {
                let end = rest.find('<').unwrap_or(rest.len());
                let data = decode(&rest[..end]);
                parent.append(Node::text(&self.heap, document, data));
                rest = &rest[end..];
                continue;
            };
            let end = tag.find('>').unwrap_or(tag.len());
            let inner = &tag[..end];
            rest = tag.get(end + 1..).unwrap_or("");
            if let Some(closed) = inner.strip_prefix('/') {
                let closed = closed.trim();
                if closed == "ruby" && open.last().is_some_and(|own| own.0 == "rt") {
                    open.pop();
                }
                if open.last().is_some_and(|own| own.0 == closed) {
                    open.pop();
                }
                continue;
            }
            if inner.starts_with(|c: char| c.is_ascii_digit()) {
                let mut time = inner;
                if timestamp(&mut time).is_some() && time.is_empty() {
                    let target = Atom::new("timestamp");
                    parent.append(Node::instruction(&self.heap, document, target, inner));
                }
                continue;
            }
            let space = inner.find([' ', '\t', '\n', '\x0c']);
            let (head, annotation) = inner.split_at(space.unwrap_or(inner.len()));
            let mut names = head.split('.');
            let kind = names.next().unwrap_or("");
            let classes: Vec<&str> = names.filter(|name| !name.is_empty()).collect();
            let local = match kind {
                "c" | "v" | "lang" => name::span,
                "i" => name::i,
                "b" => name::b,
                "u" => name::u,
                "ruby" => name::ruby,
                "rt" if open.last().is_some_and(|own| own.0 == "ruby") => name::rt,
                _ => continue,
            };
            let made = self.create_element(
                document,
                Namespace::Html,
                Atom::EMPTY,
                local,
                Atom::EMPTY,
                false,
            );
            let words: Vec<&str> = annotation.split_ascii_whitespace().collect();
            let annotation = decode(&words.join(" "));
            if kind == "v" {
                self.set_attribute(made, name::title, &annotation);
            }
            if kind == "lang" {
                self.set_attribute(made, name::lang, &annotation);
            }
            if !classes.is_empty() {
                self.set_attribute(made, name::class, &classes.join(" "));
            }
            parent.append(made);
            open.push((kind, made));
        }
        fragment
    }
}
