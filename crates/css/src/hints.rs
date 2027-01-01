//! Attributes for looks, such as `bgcolor` and `width`.

use crate::block::{Block, LazyBlock, Target};
use crate::color::Rgba;
use crate::matching::Environment;
use crate::parse::{self, Context, parse_longhand};
use crate::property::Property;
use crate::value::{Address, Value};
use crate::word::Word;
use dom::{Atom, Element, Namespace, NodeRef, name};
use std::rc::Rc;

/// Returns the declarations that the attributes of an element stand for.
pub fn of(node: NodeRef, environment: &dyn Environment) -> Option<Rc<LazyBlock>> {
    let element = node.as_element()?;
    let is_cell = matches!(element.local, name::td | name::th | name::img);
    if element.attributes().is_empty() && !is_cell && element.local != name::a {
        return None;
    }
    let mut hints = Hints {
        node,
        environment,
        element,
        sides: None,
        block: Block::default(),
    };
    match element.namespace {
        Namespace::Html => hints.html(),
        Namespace::Svg => hints.svg(),
        Namespace::MathMl => hints.math(),
        _ => {}
    }
    (!hints.block.list.is_empty()).then(|| Rc::new(hints.block.into()))
}

/// Collects declarations.
struct Hints<'a> {
    /// The element.
    node: NodeRef,
    /// What is known about it.
    environment: &'a dyn Environment,
    /// What it is.
    element: &'a Element,
    /// The width and height that count instead of its own attributes.
    sides: Option<[Option<String>; 2]>,
    /// What was found.
    block: Block,
}

/// Reads a length or percentage of old attributes.
pub fn dimension(text: &str) -> Option<Value> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0C', '\r']);
    let bytes = text.as_bytes();
    let digits = |from: usize| {
        let rest = bytes.get(from..).unwrap_or_default().iter();
        from + rest.take_while(|byte| byte.is_ascii_digit()).count()
    };
    let mut end = digits(0);
    if end == 0 {
        return None;
    }
    if bytes.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    let number: f64 = text[..end].trim_end_matches('.').parse().ok()?;
    Some(if bytes.get(end) == Some(&b'%') {
        Value::Percent(number)
    } else {
        Value::px(number)
    })
}

/// Reads a whole number at the start of a text.
fn integer(text: &str) -> Option<i64> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0C', '\r']);
    let sign = usize::from(text.starts_with(['+', '-']));
    let count = text[sign..].bytes().take_while(u8::is_ascii_digit).count();
    text[..sign + count].parse().ok()
}

/// Reads a colour the way old browsers did.
pub fn legacy_color(text: &str) -> Option<Rgba> {
    let text = text.trim_matches([' ', '\t', '\n', '\x0C', '\r']);
    if text.is_empty() || text.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if text.bytes().all(|byte| byte.is_ascii_alphabetic())
        && !text.eq_ignore_ascii_case("currentcolor")
        && let Some(Value::Named(color)) = parse_longhand(Property::COLOR, text)
    {
        return Some(color.rgba());
    }
    let digit = |c: char| c.to_digit(16).unwrap_or(0) as u8;
    let mut letters: Vec<char> = Vec::with_capacity(128);
    for c in text.chars() {
        letters.push(if (c as u32) > 0xFFFF { '0' } else { c });
        if (c as u32) > 0xFFFF {
            letters.push('0');
        }
    }
    if letters.len() == 4 && letters[0] == '#' && letters[1..].iter().all(char::is_ascii_hexdigit) {
        let part = |at: usize| digit(letters[at]) * 17;
        return Some(Rgba([part(1), part(2), part(3), 255]));
    }
    letters.truncate(128);
    if letters[0] == '#' {
        letters.remove(0);
    }
    while letters.is_empty() || !letters.len().is_multiple_of(3) {
        letters.push('0');
    }
    let length = letters.len() / 3;
    let mut from = length.saturating_sub(8);
    let start = |part: usize, from: usize| letters[part * length + from];
    while length - from > 2
        && (0..3).all(|part| !start(part, from).is_ascii_hexdigit() || start(part, from) == '0')
    {
        from += 1;
    }
    let part = |part: usize| {
        let at = part * length + from;
        if length - from == 1 {
            digit(letters[at])
        } else {
            digit(letters[at]) * 16 + digit(letters[at + 1])
        }
    };
    Some(Rgba([part(0), part(1), part(2), 255]))
}

/// Returns the table around a cell, row or group.
fn table_of(node: NodeRef) -> Option<NodeRef> {
    let mut at = node.parent();
    for _ in 0..3 {
        let parent = at?;
        if parent.is_html(name::table) {
            return Some(parent);
        }
        at = parent.parent();
    }
    None
}

impl Hints<'_> {
    /// Adds a declaration.
    fn set(&mut self, property: Property, value: impl Into<Value>) {
        self.block
            .push(Target::Known(property), value.into(), false);
    }

    /// Sets several properties to one value.
    fn set_all(&mut self, properties: &[Property], value: impl Into<Value>) {
        let value = value.into();
        for property in properties {
            self.set(*property, value.clone());
        }
    }

    /// Returns an attribute.
    fn get(&self, name: &str) -> Option<String> {
        if let (Some([width, height]), "width" | "height") = (&self.sides, name) {
            return if name == "width" { width } else { height }.clone();
        }
        self.element
            .attribute(Atom::new(name))
            .map(|value| value.to_string())
    }

    /// Reports whether there is an attribute.
    fn has(&self, name: &str) -> bool {
        self.element.has_attribute(Atom::new(name))
    }

    /// Sets a property to the length in an attribute.
    fn size(&mut self, name: &str, properties: &[Property], needs_more: bool) {
        let value = self.get(name).and_then(|text| dimension(&text));
        if let Some(value) = value
            && !(needs_more && value.resolve(100.0) == Some(0.0))
        {
            self.set_all(properties, value);
        }
    }

    /// Makes the rows and columns of a set of frames.
    fn frames(&mut self) {
        const SIDES: [(&str, Property); 2] = [
            ("rows", Property::GRID_TEMPLATE_ROWS),
            ("cols", Property::GRID_TEMPLATE_COLUMNS),
        ];
        for (name, property) in SIDES {
            let given = self.get(name).unwrap_or_default();
            let mut tracks = Vec::new();
            for part in given.split(',').map(str::trim) {
                tracks.push(match (part.strip_suffix('*'), dimension(part)) {
                    (Some(share), _) => {
                        let share = share.trim().parse().unwrap_or(1.0_f64).max(1.0);
                        format!("minmax(0, {share}fr)")
                    }
                    (None, Some(Value::Percent(part))) => format!("{part}%"),
                    (None, Some(size)) => {
                        format!("minmax(0, {}px)", size.resolve(0.0).unwrap_or(0.0))
                    }
                    (None, None) => "minmax(0, 1fr)".to_owned(),
                });
            }
            if let Some(value) = parse_longhand(property, &tracks.join(" ")) {
                self.set(property, value);
            }
        }
        let is_plain = |text: Option<String>| {
            text.is_some_and(|text| ["0", "no"].contains(&text.to_ascii_lowercase().as_str()))
        };
        if is_plain(self.get("frameborder")) || is_plain(self.get("border")) {
            self.set_all(&[Property::ROW_GAP, Property::COLUMN_GAP], Value::px(0.0));
        }
    }

    /// Sets a property to the colour in an attribute.
    fn color(&mut self, name: &str, property: Property) {
        if let Some(color) = self.get(name).and_then(|text| legacy_color(&text)) {
            self.set(property, Value::Rgba(color));
        }
    }

    /// Sets the colour and image behind an element.
    fn ground(&mut self) {
        self.color("bgcolor", Property::BACKGROUND_COLOR);
        if let Some(text) = self
            .get("background")
            .filter(|text| !text.trim().is_empty())
        {
            let address = Address {
                full: self.environment.address(self.node, &text),
                text,
            };
            self.set(Property::BACKGROUND_IMAGE, Value::Url(Rc::new(address)));
        }
    }

    /// Sets how the text and boxes inside of an element are placed.
    fn align(&mut self) {
        let Some(text) = self.get("align") else {
            return;
        };
        let word = match text.to_ascii_lowercase().as_str() {
            "center" | "middle" => Word::WEBKIT_CENTER,
            "left" => Word::WEBKIT_LEFT,
            "right" => Word::WEBKIT_RIGHT,
            "justify" => Word::JUSTIFY,
            _ => return,
        };
        self.set(Property::TEXT_ALIGN, word);
    }

    /// Sets how the content of cells is placed from top to bottom.
    fn valign(&mut self) {
        let Some(text) = self.get("valign") else {
            return;
        };
        let word = match text.to_ascii_lowercase().as_str() {
            "top" => Word::TOP,
            "middle" => Word::MIDDLE,
            "bottom" => Word::BOTTOM,
            "baseline" => Word::BASELINE,
            _ => return,
        };
        self.set(Property::VERTICAL_ALIGN, word);
    }

    /// Takes the ratio of the sides from the `width` and `height` attributes.
    fn ratio(&mut self) {
        let read = |name: &str| {
            let value = self.get(name).and_then(|text| dimension(&text))?;
            matches!(value, Value::Size(..)).then(|| value.resolve(0.0))?
        };
        if let (Some(width), Some(height)) = (read("width"), read("height")) {
            let ratio = vec![
                Word::AUTO.into(),
                Value::Number(width),
                Value::Mark('/'),
                Value::Number(height),
            ];
            self.set(Property::ASPECT_RATIO, Value::list(ratio));
        }
    }

    /// Sets what an image and what is like it takes up.
    fn embedded(&mut self, has_ratio: bool) {
        const SIDES: [Property; 4] = [
            Property::BORDER_TOP_WIDTH,
            Property::BORDER_RIGHT_WIDTH,
            Property::BORDER_BOTTOM_WIDTH,
            Property::BORDER_LEFT_WIDTH,
        ];
        self.size("width", &[Property::WIDTH], false);
        self.size("height", &[Property::HEIGHT], false);
        self.size(
            "hspace",
            &[Property::MARGIN_LEFT, Property::MARGIN_RIGHT],
            false,
        );
        self.size(
            "vspace",
            &[Property::MARGIN_TOP, Property::MARGIN_BOTTOM],
            false,
        );
        if has_ratio {
            self.ratio();
        }
        let align = self.get("align").unwrap_or_default().to_ascii_lowercase();
        match align.as_str() {
            "left" => self.set(Property::FLOAT, Word::LEFT),
            "right" => self.set(Property::FLOAT, Word::RIGHT),
            "top" | "texttop" => self.set(Property::VERTICAL_ALIGN, Word::TOP),
            "middle" | "center" | "absmiddle" | "abscenter" => {
                self.set(Property::VERTICAL_ALIGN, Word::MIDDLE);
            }
            "bottom" | "baseline" => self.set(Property::VERTICAL_ALIGN, Word::BASELINE),
            _ => {}
        }
        let border = self.get("border").and_then(|text| integer(&text));
        if let Some(border) = border.filter(|border| *border > 0) {
            self.set_all(&SIDES, Value::px(border as f64));
            self.lines(Word::SOLID);
        }
    }

    /// Sets the kind of the lines around an element.
    fn lines(&mut self, word: Word) {
        self.set_all(
            &[
                Property::BORDER_TOP_STYLE,
                Property::BORDER_RIGHT_STYLE,
                Property::BORDER_BOTTOM_STYLE,
                Property::BORDER_LEFT_STYLE,
            ],
            word,
        );
    }

    /// Sets the kinds of single lines from the top clockwise.
    fn some_lines(&mut self, words: [Word; 4]) {
        let sides = [
            Property::BORDER_TOP_STYLE,
            Property::BORDER_RIGHT_STYLE,
            Property::BORDER_BOTTOM_STYLE,
            Property::BORDER_LEFT_STYLE,
        ];
        for (side, word) in sides.into_iter().zip(words) {
            self.set(side, word);
        }
    }

    /// Sets the width of the lines around an element.
    fn line_widths(&mut self, width: f64) {
        self.set_all(
            &[
                Property::BORDER_TOP_WIDTH,
                Property::BORDER_RIGHT_WIDTH,
                Property::BORDER_BOTTOM_WIDTH,
                Property::BORDER_LEFT_WIDTH,
            ],
            Value::px(width),
        );
    }

    /// Collects what the attributes of a table say.
    fn table(&mut self) {
        self.ground();
        self.size("width", &[Property::WIDTH], true);
        self.size("height", &[Property::HEIGHT], false);
        if let Some(space) = self.get("cellspacing").and_then(|text| dimension(&text)) {
            let space = Value::px(space.resolve(0.0).unwrap_or(0.0));
            self.set(
                Property::BORDER_SPACING,
                Value::list(vec![space.clone(), space]),
            );
        }
        match self
            .get("align")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "left" => self.set(Property::FLOAT, Word::LEFT),
            "right" => self.set(Property::FLOAT, Word::RIGHT),
            "center" => {
                self.set_all(&[Property::MARGIN_LEFT, Property::MARGIN_RIGHT], Word::AUTO);
            }
            _ => {}
        }
        if let Some(text) = self.get("border") {
            let width = integer(&text).unwrap_or(1).max(0);
            if width > 0 {
                self.line_widths(width as f64);
                self.lines(Word::OUTSET);
            }
        }
        if let Some(color) = self.get("bordercolor").and_then(|text| legacy_color(&text)) {
            let sides = [
                Property::BORDER_TOP_COLOR,
                Property::BORDER_RIGHT_COLOR,
                Property::BORDER_BOTTOM_COLOR,
                Property::BORDER_LEFT_COLOR,
            ];
            self.set_all(&sides, Value::Rgba(color));
        }
        let rules = self.get("rules").unwrap_or_default().to_ascii_lowercase();
        if matches!(rules.as_str(), "none" | "groups" | "rows" | "cols" | "all") {
            self.set(Property::BORDER_COLLAPSE, Word::COLLAPSE);
            if !self.has("border") {
                self.lines(Word::HIDDEN);
            }
        }
        let (shown, hidden) = (Word::OUTSET, Word::HIDDEN);
        let lines = match self
            .get("frame")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "void" => [hidden; 4],
            "above" => [shown, hidden, hidden, hidden],
            "below" => [hidden, hidden, shown, hidden],
            "hsides" => [shown, hidden, shown, hidden],
            "lhs" => [hidden, hidden, hidden, shown],
            "rhs" => [hidden, shown, hidden, hidden],
            "vsides" => [hidden, shown, hidden, shown],
            "box" | "border" => [shown; 4],
            _ => return,
        };
        self.some_lines(lines);
        if !self.has("border") {
            self.line_widths(1.0);
        }
    }

    /// Collects what the attributes of a cell and its table say.
    fn cell(&mut self) {
        let table = table_of(self.node);
        if let Some(table) = table.and_then(|table| table.as_element().map(|_| table)) {
            let table = table.as_element().expect("it is one");
            let get = |name: &str| {
                table
                    .attribute(Atom::new(name))
                    .map(|text| text.to_string())
            };
            if let Some(space) = get("cellpadding").and_then(|text| dimension(&text)) {
                let sides = [
                    Property::PADDING_TOP,
                    Property::PADDING_RIGHT,
                    Property::PADDING_BOTTOM,
                    Property::PADDING_LEFT,
                ];
                self.set_all(&sides, space);
            }
            let border = get("border").map(|text| integer(&text).unwrap_or(1));
            if border.is_some_and(|border| border > 0) {
                self.line_widths(1.0);
                self.lines(Word::INSET);
            }
            if let Some(color) = get("bordercolor").and_then(|text| legacy_color(&text)) {
                let sides = [
                    Property::BORDER_TOP_COLOR,
                    Property::BORDER_RIGHT_COLOR,
                    Property::BORDER_BOTTOM_COLOR,
                    Property::BORDER_LEFT_COLOR,
                ];
                self.set_all(&sides, Value::Rgba(color));
            }
            let (none, line) = (Word::NONE, Word::SOLID);
            let lines = match get("rules")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "none" | "groups" => Some([none; 4]),
                "rows" => Some([line, none, line, none]),
                "cols" => Some([none, line, none, line]),
                "all" => Some([line; 4]),
                _ => None,
            };
            if let Some(lines) = lines {
                self.line_widths(1.0);
                self.some_lines(lines);
            }
        }
        self.ground();
        self.size("width", &[Property::WIDTH], true);
        self.size("height", &[Property::HEIGHT], true);
        self.align();
        self.valign();
        if self.has("nowrap") {
            self.set(Property::TEXT_WRAP_MODE, Word::NOWRAP);
        }
    }

    /// Collects what the attributes of a line across the page say.
    fn rule(&mut self) {
        match self
            .get("align")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "left" => {
                self.set(Property::MARGIN_LEFT, Value::ZERO);
                self.set(Property::MARGIN_RIGHT, Word::AUTO);
            }
            "right" => {
                self.set(Property::MARGIN_LEFT, Word::AUTO);
                self.set(Property::MARGIN_RIGHT, Value::ZERO);
            }
            _ => {}
        }
        self.color("color", Property::COLOR);
        let is_flat = self.has("color") || self.has("noshade");
        let size = self.get("size").and_then(|text| integer(&text));
        if is_flat {
            self.lines(Word::SOLID);
        }
        if let Some(size) = size.filter(|size| *size > 0) {
            if is_flat {
                self.line_widths(size as f64 / 2.0);
            } else if size == 1 {
                self.set(Property::BORDER_BOTTOM_WIDTH, Value::ZERO);
            } else {
                self.set(Property::HEIGHT, Value::px(size as f64 - 2.0));
            }
        }
        self.size("width", &[Property::WIDTH], false);
    }

    /// Collects what the attributes of `font` say.
    fn font(&mut self) {
        self.color("color", Property::COLOR);
        if let Some(value) = self
            .get("face")
            .and_then(|text| parse_longhand(Property::FONT_FAMILY, &text))
        {
            self.set(Property::FONT_FAMILY, value);
        }
        let Some(text) = self.get("size") else { return };
        let text = text.trim_start();
        let Some(number) = integer(text) else { return };
        let number = if text.starts_with(['+', '-']) {
            number + 3
        } else {
            number
        };
        let sizes = [
            Word::X_SMALL,
            Word::SMALL,
            Word::MEDIUM,
            Word::LARGE,
            Word::X_LARGE,
            Word::XX_LARGE,
            Word::XXX_LARGE,
        ];
        self.set(Property::FONT_SIZE, sizes[number.clamp(1, 7) as usize - 1]);
    }

    /// Sets the marks of a list.
    fn marks(&mut self) {
        let Some(text) = self.get("type") else { return };
        let is_unordered = self.element.local == name::ul;
        let is_ordered = self.element.local == name::ol;
        let name = match text.as_str() {
            "1" if !is_unordered => "decimal",
            "a" if !is_unordered => "lower-alpha",
            "A" if !is_unordered => "upper-alpha",
            "i" if !is_unordered => "lower-roman",
            "I" if !is_unordered => "upper-roman",
            _ if is_ordered => return,
            _ => match text.to_ascii_lowercase().as_str() {
                "none" => "none",
                "disc" => "disc",
                "circle" => "circle",
                "square" => "square",
                _ => return,
            },
        };
        if let Some(value) = parse_longhand(Property::LIST_STYLE_TYPE, name) {
            self.set(Property::LIST_STYLE_TYPE, value);
        }
    }

    /// Collects what the attributes of an HTML element say.
    fn html(&mut self) {
        match self.element.local.as_str() {
            "body" => {
                self.ground();
                self.color("text", Property::COLOR);
                for (names, side) in [
                    (["marginheight", "topmargin"], Property::MARGIN_TOP),
                    (["marginheight", "bottommargin"], Property::MARGIN_BOTTOM),
                    (["marginwidth", "leftmargin"], Property::MARGIN_LEFT),
                    (["marginwidth", "rightmargin"], Property::MARGIN_RIGHT),
                ] {
                    let name = if self.has(names[0]) {
                        names[0]
                    } else {
                        names[1]
                    };
                    self.size(name, &[side], false);
                }
            }
            "a" => {
                let body = self
                    .node
                    .owner()
                    .children()
                    .find(|child| child.is_html(name::html))
                    .and_then(|html| html.children().find(|child| child.is_html(name::body)));
                let color = body.and_then(|body| {
                    let text = body.as_element()?.attribute(Atom::new("link"))?.to_string();
                    legacy_color(&text)
                });
                if let Some(color) = color.filter(|_| self.has("href")) {
                    self.set(Property::COLOR, Value::Rgba(color));
                }
            }
            "table" => self.table(),
            "td" | "th" => self.cell(),
            "tr" | "tbody" | "thead" | "tfoot" => {
                self.ground();
                self.align();
                self.valign();
                self.size("height", &[Property::HEIGHT], false);
            }
            "col" | "colgroup" => {
                self.size("width", &[Property::WIDTH], false);
                self.align();
                self.valign();
            }
            "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.align(),
            "caption" => match self
                .get("align")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "bottom" => self.set(Property::CAPTION_SIDE, Word::BOTTOM),
                _ => self.align(),
            },
            "img" => {
                self.sides = self.environment.source_sides(self.node);
                self.embedded(true);
            }
            "video" => self.embedded(true),
            "canvas" => self.ratio(),
            "embed" | "iframe" | "object" => self.embedded(false),
            "frameset" => self.frames(),
            "input" => {
                let is_image = self
                    .get("type")
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("image"));
                if is_image {
                    self.embedded(true);
                }
            }
            "source" => {}
            "marquee" => {
                self.ground();
                self.size("width", &[Property::WIDTH], false);
                self.size("height", &[Property::HEIGHT], false);
                self.size(
                    "hspace",
                    &[Property::MARGIN_LEFT, Property::MARGIN_RIGHT],
                    false,
                );
                self.size(
                    "vspace",
                    &[Property::MARGIN_TOP, Property::MARGIN_BOTTOM],
                    false,
                );
            }
            "hr" => self.rule(),
            "font" => self.font(),
            "br" => match self
                .get("clear")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "left" => self.set(Property::CLEAR, Word::LEFT),
                "right" => self.set(Property::CLEAR, Word::RIGHT),
                "all" | "both" => self.set(Property::CLEAR, Word::BOTH),
                _ => {}
            },
            "pre" if self.has("wrap") => {
                self.set(Property::TEXT_WRAP_MODE, Word::WRAP);
            }
            "textarea" => {
                if self
                    .get("wrap")
                    .is_some_and(|wrap| wrap.eq_ignore_ascii_case("off"))
                {
                    self.set(Property::TEXT_WRAP_MODE, Word::NOWRAP);
                }
            }
            "ol" | "ul" | "li" => self.marks(),
            _ => {}
        }
    }

    /// Collects the attributes of an SVG element that are properties.
    fn svg(&mut self) {
        let local = self.element.local.as_str();
        let names: Vec<(Atom, String)> = {
            let attributes = self.element.attributes();
            let own = attributes
                .iter()
                .filter(|each| each.namespace == Namespace::None);
            own.map(|each| (each.local, each.value.to_string()))
                .collect()
        };
        for (name, text) in names {
            let property = match name.as_str() {
                "transform" | "gradientTransform" | "patternTransform" => {
                    let fits = match local {
                        "linearGradient" | "radialGradient" => name.as_str() == "gradientTransform",
                        "pattern" => name.as_str() == "patternTransform",
                        _ => name.as_str() == "transform",
                    };
                    if let Some(value) = transform(&text).filter(|_| fits) {
                        self.set(Property::TRANSFORM, value);
                    }
                    continue;
                }
                "width" | "height"
                    if !matches!(local, "svg" | "rect" | "image" | "foreignObject") =>
                {
                    continue;
                }
                "x" | "y" if !matches!(local, "svg" | "rect" | "image" | "foreignObject") => {
                    continue;
                }
                "cx" | "cy" if !matches!(local, "circle" | "ellipse") => continue,
                "r" if local != "circle" => continue,
                "rx" | "ry" if !matches!(local, "rect" | "ellipse") => continue,
                "d" if local != "path" => continue,
                name if is_presentation(name) => name,
                _ => continue,
            };
            let property = if property == "d" { "d" } else { name.as_str() };
            let Some(property) = Property::find(property) else {
                continue;
            };
            let text = match (property, text.trim()) {
                (Property::D, text) => {
                    let mut quoted = String::from("path(");
                    crate::value::write_text(&mut quoted, text);
                    quoted.push(')');
                    quoted
                }
                (_, text) => text.to_owned(),
            };
            let mut found = Vec::new();
            let context = Context {
                base: "",
                is_quirky: false,
            };
            let is_read = parse::parse(property, &text, context, &mut found)
                || parse::parse(property, &in_pixels(&text), context, &mut found);
            if is_read {
                for (property, value) in found {
                    self.set(property, value);
                }
            }
        }
    }

    /// Collects what the attributes of a formula say.
    fn math(&mut self) {
        for (name, property) in [
            ("mathcolor", Property::COLOR),
            ("mathbackground", Property::BACKGROUND_COLOR),
            ("mathsize", Property::FONT_SIZE),
        ] {
            if let Some(value) = self
                .get(name)
                .and_then(|text| parse_longhand(property, text.trim()))
            {
                self.set(property, value);
            }
        }
        if let Some(text) = self.get("dir") {
            match text.to_ascii_lowercase().as_str() {
                "ltr" => self.set(Property::DIRECTION, Word::LTR),
                "rtl" => self.set(Property::DIRECTION, Word::RTL),
                _ => {}
            }
        }
        match self
            .get("displaystyle")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "true" => self.set(Property::MATH_STYLE, Word::NORMAL),
            "false" => self.set(Property::MATH_STYLE, Word::COMPACT),
            _ => {}
        }
        if let Some(value) = self.get("scriptlevel") {
            let value = value.trim();
            let text = if value.starts_with(['+', '-']) {
                format!("add({})", value.trim_start_matches('+'))
            } else {
                value.to_owned()
            };
            if let Some(value) = parse_longhand(Property::MATH_DEPTH, &text) {
                self.set(Property::MATH_DEPTH, value);
            }
        }
    }
}

/// Reads the `transform` attribute, whose numbers have no units.
pub fn transform(text: &str) -> Option<Value> {
    if let Some(value) = parse_longhand(Property::TRANSFORM, text) {
        return Some(value);
    }
    let mut css = String::with_capacity(text.len() + 16);
    let mut rest = text.trim_matches([' ', '\t', '\n', '\r', ',']);
    while !rest.is_empty() {
        let (name, after) = rest.split_once('(')?;
        let (inside, after) = after.split_once(')')?;
        rest = after.trim_start_matches([' ', '\t', '\n', '\r', ',']);
        let numbers = numbers(inside)?;
        let list = |unit: &str| {
            let parts: Vec<String> = numbers
                .iter()
                .map(|number| format!("{number}{unit}"))
                .collect();
            parts.join(",")
        };
        let made = match (name.trim(), numbers.len()) {
            ("matrix", 6) => format!("matrix({})", list("")),
            ("translate", 1 | 2) => format!("translate({})", list("px")),
            ("scale", 1 | 2) => format!("scale({})", list("")),
            ("rotate", 1) => format!("rotate({})", list("deg")),
            ("rotate", 3) => {
                let (x, y) = (numbers[1], numbers[2]);
                format!(
                    "translate({x}px,{y}px) rotate({}deg) translate({}px,{}px)",
                    numbers[0], -x, -y
                )
            }
            ("skewX", 1) => format!("skewX({})", list("deg")),
            ("skewY", 1) => format!("skewY({})", list("deg")),
            _ => return None,
        };
        css.push_str(&made);
        css.push(' ');
    }
    parse_longhand(Property::TRANSFORM, css.trim())
}

/// Reads numbers with spaces or commas between them, or only a sign.
pub fn numbers(text: &str) -> Option<Vec<f64>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        while bytes
            .get(at)
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b',')
        {
            at += 1;
        }
        if at == bytes.len() {
            return Some(out);
        }
        let start = at;
        if matches!(bytes[at], b'+' | b'-') {
            at += 1;
        }
        let mut has_dot = false;
        while let Some(byte) = bytes.get(at) {
            match byte {
                b'0'..=b'9' => {}
                b'.' if !has_dot => has_dot = true,
                b'e' | b'E'
                    if bytes.get(at + 1).is_some_and(|next| {
                        next.is_ascii_digit() || matches!(next, b'+' | b'-')
                    }) =>
                {
                    at += 1;
                    has_dot = true;
                }
                _ => break,
            }
            at += 1;
        }
        out.push(text[start..at].parse().ok()?);
    }
}

/// Returns a presentation attribute with its numbers that have no unit taken
/// as pixels.
fn in_pixels(text: &str) -> String {
    let parts = text.split_ascii_whitespace().map(|part| {
        if part.parse::<f64>().is_ok() {
            format!("{part}px")
        } else {
            part.to_owned()
        }
    });
    parts.collect::<Vec<String>>().join(" ")
}

/// Reports whether an attribute of SVG is also a property.
fn is_presentation(name: &str) -> bool {
    matches!(
        name,
        "alignment-baseline"
            | "baseline-shift"
            | "clip-path"
            | "clip-rule"
            | "color"
            | "color-interpolation"
            | "color-interpolation-filters"
            | "cursor"
            | "cx"
            | "cy"
            | "d"
            | "direction"
            | "display"
            | "dominant-baseline"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "filter"
            | "flood-color"
            | "flood-opacity"
            | "font-family"
            | "font-size"
            | "font-size-adjust"
            | "font-stretch"
            | "font-style"
            | "font-variant"
            | "font-weight"
            | "glyph-orientation-horizontal"
            | "glyph-orientation-vertical"
            | "height"
            | "image-rendering"
            | "letter-spacing"
            | "lighting-color"
            | "marker-end"
            | "marker-mid"
            | "marker-start"
            | "mask"
            | "mask-type"
            | "opacity"
            | "overflow"
            | "paint-order"
            | "pointer-events"
            | "r"
            | "rx"
            | "ry"
            | "shape-rendering"
            | "stop-color"
            | "stop-opacity"
            | "stroke"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-opacity"
            | "stroke-width"
            | "text-anchor"
            | "text-decoration"
            | "text-overflow"
            | "text-rendering"
            | "transform-origin"
            | "unicode-bidi"
            | "vector-effect"
            | "visibility"
            | "white-space"
            | "width"
            | "word-spacing"
            | "writing-mode"
            | "x"
            | "y"
    )
}
