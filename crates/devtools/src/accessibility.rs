//! The tree assistive technology sees: the `Accessibility` domain, with the
//! roles of HTML and ARIA and the computation of names and descriptions.

use crate::agent::{Agent, Session};
use crate::message::{Answer, Failure, fail, nothing, text, unknown};
use css::cascade::PseudoKey;
use css::value::Value;
use css::{Property, Word};
use dom::{Atom, Kind, Namespace, NodeRef, Tree};
use json::{Json, object};
use std::collections::{HashMap, HashSet};
use web::form::{control_type, value_of};
use web::web::Web;

/// One node of the accessibility tree.
struct Ax {
    /// The number clients know the node by; negative where no node of the
    /// document stands for it.
    number: i64,
    /// The role.
    role: String,
    /// Whether the role is one of the browser's own and not one of ARIA.
    is_internal: bool,
    /// Whether assistive technology passes over the node.
    ignored: bool,
    /// The name.
    name: String,
    /// The description.
    description: String,
    /// The value of a control.
    value: Option<Json>,
    /// What else holds for the node: names, kinds of value and values.
    properties: Vec<(&'static str, &'static str, Json)>,
    /// The number of the node in the document.
    backend: Option<i64>,
    /// The places of the children in the tree.
    children: Vec<usize>,
    /// The place of the parent in the tree.
    parent: Option<usize>,
}

/// Returns an attribute of an element by its name.
fn attribute(node: NodeRef, name: &str) -> Option<String> {
    let element = node.as_element()?;
    Some(element.attribute(Atom::new(name))?.to_string())
}

/// Returns an attribute of an element unless it is only space.
fn filled(node: NodeRef, name: &str) -> Option<String> {
    attribute(node, name).filter(|value| !value.trim().is_empty())
}

/// Returns the local name of an HTML element, or nothing.
fn tag(node: NodeRef) -> &'static str {
    match node.as_element() {
        Some(element) if element.namespace == Namespace::Html => element.local.as_str(),
        _ => "",
    }
}

/// Collapses runs of white space that CSS would collapse, keeping spaces that
/// do not break.
fn collapse(text: &str) -> String {
    let words = text.split([' ', '\t', '\r', '\n', '\x0c']);
    words
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns the role an element asks for, the first one that is known.
fn asked_role(node: NodeRef) -> Option<String> {
    const KNOWN: &str = " alert alertdialog application article banner blockquote button \
        caption cell checkbox code columnheader combobox complementary contentinfo \
        definition deletion dialog directory document emphasis feed figure form generic \
        grid gridcell group heading img image insertion link list listbox listitem log \
        main mark marquee math menu menubar menuitem menuitemcheckbox menuitemradio \
        meter navigation none note option paragraph presentation progressbar radio \
        radiogroup region row rowgroup rowheader scrollbar search searchbox separator \
        slider spinbutton status strong subscript superscript switch tab table tablist \
        tabpanel term textbox time timer toolbar tooltip tree treegrid treeitem \
        graphics-document graphics-object graphics-symbol doc-cover doc-chapter ";
    let asked = attribute(node, "role")?;
    let mut words = asked.split_ascii_whitespace();
    let found = words.find(|word| KNOWN.contains(&format!(" {word} ")))?;
    Some(
        match found {
            "presentation" => "none",
            "img" => "image",
            "directory" => "list",
            other => other,
        }
        .to_owned(),
    )
}

/// Reports whether an element is inside of what starts a section, so that a
/// header or footer in it is not the one of the page.
fn is_sectioned(node: NodeRef) -> bool {
    node.ancestors()
        .any(|one| matches!(tag(one), "article" | "aside" | "main" | "nav" | "section"))
}

/// Returns the role of an element by what it is, and whether the role is one of
/// the browser's own.
fn native_role(node: NodeRef) -> (&'static str, bool) {
    if let Some(element) = node.as_element()
        && element.namespace == Namespace::Svg
    {
        return match element.local.as_str() {
            "svg" => ("image", false),
            "a" => ("link", false),
            _ => ("generic", false),
        };
    }
    let role = match tag(node) {
        "a" | "area" if attribute(node, "href").is_some() => "link",
        "address" | "details" | "fieldset" | "hgroup" | "optgroup" => "group",
        "article" => "article",
        "aside" => "complementary",
        "blockquote" => "blockquote",
        "button" => "button",
        "caption" => "caption",
        "code" => "code",
        "datalist" => "listbox",
        "dd" => "definition",
        "del" => "deletion",
        "dfn" | "dt" => "term",
        "dialog" => "dialog",
        "em" => "emphasis",
        "figure" => "figure",
        "footer" if !is_sectioned(node) => "contentinfo",
        "form" => "form",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "heading",
        "header" if !is_sectioned(node) => "banner",
        "hr" => "separator",
        "img" if attribute(node, "alt").as_deref() == Some("") => "none",
        "img" => "image",
        "input" => match control_type(node).as_str() {
            "button" | "submit" | "reset" | "image" | "file" => "button",
            "checkbox" => "checkbox",
            "radio" => "radio",
            "range" => "slider",
            "number" => "spinbutton",
            "color" => return ("ColorWell", true),
            "date" => return ("Date", true),
            "datetime-local" | "month" | "week" => return ("DateTime", true),
            "time" => return ("InputTime", true),
            kind if attribute(node, "list").is_some() && kind != "password" => "combobox",
            "search" => "searchbox",
            _ => "textbox",
        },
        "ins" => "insertion",
        "li" => "listitem",
        "main" => "main",
        "mark" => "mark",
        "math" => "math",
        "menu" | "ol" | "ul" => "list",
        "meter" => "meter",
        "nav" => "navigation",
        "option" => "option",
        "output" => "status",
        "p" => "paragraph",
        "progress" => "progressbar",
        "search" => "search",
        "section" if filled(node, "aria-label").is_some() => "region",
        "section" if filled(node, "aria-labelledby").is_some() => "region",
        "select" => match is_list_box(node) {
            true => "listbox",
            false => "combobox",
        },
        "strong" => "strong",
        "sub" => "subscript",
        "sup" => "superscript",
        "table" => "table",
        "tbody" | "tfoot" | "thead" => "rowgroup",
        "td" => "cell",
        "textarea" => "textbox",
        "th" if attribute(node, "scope").as_deref() == Some("row") => "rowheader",
        "th" => "columnheader",
        "time" => "time",
        "tr" => "row",
        "audio" => return ("Audio", true),
        "video" => return ("Video", true),
        "canvas" => return ("Canvas", true),
        "iframe" | "frame" => return ("Iframe", true),
        "label" => return ("LabelText", true),
        "legend" => return ("Legend", true),
        "figcaption" => return ("Figcaption", true),
        "summary" => return ("DisclosureTriangle", true),
        "br" => return ("LineBreak", true),
        "embed" | "object" => return ("EmbeddedObject", true),
        "dl" => return ("DescriptionList", true),
        "pre" => return ("Pre", true),
        _ => "generic",
    };
    (role, false)
}

/// Reports whether a list to choose from shows several of its options at once.
fn is_list_box(select: NodeRef) -> bool {
    let size = attribute(select, "size").and_then(|size| size.trim().parse::<u32>().ok());
    attribute(select, "multiple").is_some() || size.is_some_and(|size| size > 1)
}

/// Reports whether a role takes its name from what is inside of it.
fn is_named_by_content(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "cell"
            | "checkbox"
            | "columnheader"
            | "gridcell"
            | "heading"
            | "link"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "option"
            | "radio"
            | "row"
            | "rowheader"
            | "switch"
            | "tab"
            | "tooltip"
            | "treeitem"
            | "DisclosureTriangle"
    )
}

/// Reports whether an attribute that means something on every element is there.
fn has_global_aria(node: NodeRef) -> bool {
    [
        "aria-label",
        "aria-labelledby",
        "aria-describedby",
        "aria-live",
        "aria-atomic",
        "aria-busy",
        "aria-controls",
        "aria-details",
        "aria-keyshortcuts",
        "aria-owns",
    ]
    .iter()
    .any(|name| attribute(node, name).is_some())
}

/// Returns the nodes that are shown inside of a node, in the order they are
/// shown in.
fn shown_children(node: NodeRef) -> Vec<NodeRef> {
    if let Some(root) = node.any_shadow() {
        return root.children().collect();
    }
    if tag(node) == "slot" {
        let assigned = web::shadow::assigned_nodes(node);
        if !assigned.is_empty() {
            return assigned;
        }
    }
    node.children().collect()
}

/// Builds the accessibility tree of a document.
struct Builder<'a> {
    /// The session's agent, which numbers nodes.
    agent: &'a Agent,
    /// The page.
    web: &'a Web,
    /// The elements by their ids.
    ids: HashMap<String, NodeRef>,
    /// The labels of controls.
    labels: HashMap<usize, Vec<NodeRef>>,
    /// The element that has the focus.
    focused: Option<NodeRef>,
    /// The nodes made so far.
    nodes: Vec<Ax>,
    /// How many nodes without a node of the document were made.
    made: i64,
    /// Whether a space that follows would be collapsed away.
    after_space: bool,
    /// The text the current line ends with, if it ends with text.
    last_text: Option<usize>,
    /// The element that was asked about, which keeps a node of its own.
    wanted: Option<NodeRef>,
}

impl<'a> Builder<'a> {
    /// Gathers what names are looked up by in a document.
    fn new(agent: &'a Agent, document: NodeRef) -> Builder<'a> {
        let web = agent.web();
        let mut builder = Builder {
            agent,
            web,
            ids: HashMap::new(),
            labels: HashMap::new(),
            focused: web::document::info(document).and_then(|info| info.focused.get()),
            nodes: Vec::new(),
            made: 0,
            after_space: true,
            last_text: None,
            wanted: None,
        };
        let mut all = vec![document];
        let mut labels = Vec::new();
        while let Some(node) = all.pop() {
            if let Some(id) = filled(node, "id") {
                builder.ids.entry(id).or_insert(node);
            }
            if tag(node) == "label" {
                labels.push(node);
            }
            let inner = node.any_shadow();
            all.extend(inner);
            let children: Vec<NodeRef> = node.children().collect();
            all.extend(children.into_iter().rev());
        }
        for label in labels {
            if let Some(control) = web::form::labeled(label) {
                let known = builder.labels.entry(control.as_ptr() as usize);
                known.or_default().push(label);
            }
        }
        builder
    }

    /// Reports whether an element is not rendered at all.
    fn is_gone(&self, node: NodeRef) -> bool {
        if tag(node) == "option" || tag(node) == "optgroup" {
            return false;
        }
        node.kind() == Kind::Element
            && self.web.style_of(node).word(Property::DISPLAY) == Word::NONE
    }

    /// Reports whether an element is kept from assistive technology, though it
    /// may take room.
    fn is_hidden(&self, node: NodeRef) -> bool {
        if node.kind() != Kind::Element {
            return false;
        }
        attribute(node, "aria-hidden").as_deref() == Some("true")
            || attribute(node, "inert").is_some()
            || self.web.style_of(node).word(Property::VISIBILITY) != Word::VISIBLE
    }

    /// Returns a text as the style of an element writes it.
    fn transformed(&self, element: NodeRef, text: &str) -> String {
        if element.kind() != Kind::Element {
            return text.to_owned();
        }
        match self.web.style_of(element).word(Property::TEXT_TRANSFORM) {
            Word::UPPERCASE => text.to_uppercase(),
            Word::LOWERCASE => text.to_lowercase(),
            _ => text.to_owned(),
        }
    }

    /// Returns the text a pseudo-element adds.
    fn generated(&self, node: NodeRef, key: PseudoKey) -> String {
        let Some(style) = self.web.pseudo_style(node, key) else {
            return String::new();
        };
        if style.word(Property::DISPLAY) == Word::NONE {
            return String::new();
        }
        let items = style.get(Property::CONTENT).items();
        let slash = items.iter().position(|item| *item == Value::Mark('/'));
        let shown = match slash {
            Some(at) => &items[at + 1..],
            None => items,
        };
        let mut text = String::new();
        for item in shown {
            if let Value::Text(own) = item {
                text.push_str(own);
            }
        }
        text
    }

    /// Returns the elements an attribute names by their ids.
    fn referred(&self, node: NodeRef, name: &str) -> Vec<NodeRef> {
        let value = attribute(node, name).unwrap_or_default();
        let ids = value.split_ascii_whitespace();
        ids.filter_map(|id| self.ids.get(id).copied()).collect()
    }

    /// Adds the text a node contributes to a name. `is_hidden_kept` is set when
    /// the walk started at a node that was hidden and named explicitly.
    fn gather(
        &self,
        node: NodeRef,
        is_hidden_kept: bool,
        seen: &mut HashSet<usize>,
        out: &mut String,
    ) {
        if let Some(text) = node.as_text() {
            let parent = node.parent().unwrap_or(node);
            out.push_str(&self.transformed(parent, &text));
            return;
        }
        if node.kind() != Kind::Element || !seen.insert(node.as_ptr() as usize) {
            return;
        }
        if !is_hidden_kept && (self.is_gone(node) || self.is_hidden(node)) {
            return;
        }
        if matches!(tag(node), "script" | "style" | "template" | "noscript") {
            return;
        }
        let style = self.web.style_of(node);
        let display = style.get(Property::DISPLAY).word();
        let is_apart = tag(node) == "br"
            || !matches!(display, Some(Word::INLINE | Word::CONTENTS | Word::NONE));
        if is_apart {
            out.push(' ');
        }
        let role = asked_role(node).unwrap_or_else(|| native_role(node).0.to_owned());
        if let Some(label) = filled(node, "aria-label") {
            out.push_str(&label);
        } else if matches!(tag(node), "input" | "select" | "textarea") {
            match role.as_str() {
                "textbox" | "searchbox" | "spinbutton" | "slider" => {
                    out.push_str(&value_of(node));
                }
                "combobox" | "listbox" => out.push_str(&chosen_text(node)),
                "button" => out.push_str(&self.own_name(node, &role)),
                _ => {}
            }
        } else if let Some(alt) = attribute(node, "alt")
            && matches!(tag(node), "img" | "area")
        {
            out.push_str(&alt);
        } else {
            let before = out.len();
            self.gather_inside(node, is_hidden_kept, seen, out);
            if out[before..].trim().is_empty()
                && let Some(title) = filled(node, "title")
            {
                out.push_str(&title);
            }
        }
        if is_apart {
            out.push(' ');
        }
    }

    /// Adds the text of what is inside of an element to a name.
    fn gather_inside(
        &self,
        node: NodeRef,
        is_hidden_kept: bool,
        seen: &mut HashSet<usize>,
        out: &mut String,
    ) {
        out.push_str(&self.generated(node, PseudoKey::Before));
        if node
            .as_element()
            .is_some_and(|element| element.namespace == Namespace::Svg)
        {
            let title = node.children().find(|child| {
                child
                    .as_element()
                    .is_some_and(|element| element.local.as_str() == "title")
            });
            if let Some(title) = title {
                for child in title.children() {
                    self.gather(child, is_hidden_kept, seen, out);
                }
                return;
            }
        }
        for child in shown_children(node) {
            self.gather(child, is_hidden_kept, seen, out);
        }
        out.push_str(&self.generated(node, PseudoKey::After));
    }

    /// Returns the text of an element that another refers to.
    fn text_of(&self, node: NodeRef, seen: &mut HashSet<usize>) -> String {
        let is_hidden = self.is_gone(node) || self.is_hidden(node);
        let mut out = String::new();
        if let Some(label) = filled(node, "aria-label") {
            out = label;
        } else if matches!(tag(node), "input" | "select" | "textarea" | "img") {
            self.gather(node, is_hidden, seen, &mut out);
        } else {
            seen.insert(node.as_ptr() as usize);
            self.gather_inside(node, is_hidden, seen, &mut out);
        }
        out
    }

    /// Returns the text of the first child of a kind.
    fn child_text(&self, node: NodeRef, wanted: &str) -> Option<String> {
        let child = node.children().find(|child| {
            child
                .as_element()
                .is_some_and(|element| element.local.as_str() == wanted)
        })?;
        let mut out = String::new();
        self.gather_inside(child, false, &mut HashSet::new(), &mut out);
        Some(out)
    }

    /// Returns the name the markup of an element gives it, apart from ARIA.
    fn own_name(&self, node: NodeRef, role: &str) -> String {
        if let Some(labels) = self.labels.get(&(node.as_ptr() as usize)) {
            let mut out = String::new();
            for label in labels {
                let mut seen = HashSet::from([node.as_ptr() as usize]);
                out.push(' ');
                self.gather_inside(*label, false, &mut seen, &mut out);
            }
            if !out.trim().is_empty() {
                return out;
            }
        }
        let named = match tag(node) {
            "img" | "area" => attribute(node, "alt"),
            "input" => match control_type(node).as_str() {
                "button" => attribute(node, "value"),
                "submit" => attribute(node, "value").or_else(|| Some("Submit".to_owned())),
                "reset" => attribute(node, "value").or_else(|| Some("Reset".to_owned())),
                "image" => filled(node, "alt")
                    .or_else(|| filled(node, "value"))
                    .or_else(|| Some("Submit".to_owned())),
                "file" => Some("Choose File".to_owned()),
                _ => None,
            },
            "fieldset" => self.child_text(node, "legend"),
            "table" => self.child_text(node, "caption"),
            "figure" => self.child_text(node, "figcaption"),
            "optgroup" => attribute(node, "label"),
            "option" => filled(node, "label"),
            _ if node
                .as_element()
                .is_some_and(|element| element.namespace == Namespace::Svg) =>
            {
                self.child_text(node, "title")
            }
            _ => None,
        };
        if let Some(named) = named.filter(|named| !named.is_empty()) {
            return named;
        }
        if is_named_by_content(role) && tag(node) != "select" {
            let mut out = String::new();
            let mut seen = HashSet::from([node.as_ptr() as usize]);
            self.gather_inside(node, false, &mut seen, &mut out);
            return out;
        }
        String::new()
    }

    /// Returns the name of an element and whether its `title` was taken for it.
    fn name_of(&self, node: NodeRef, role: &str) -> (String, bool) {
        let mut seen = HashSet::new();
        let mut referred = String::new();
        for other in self.referred(node, "aria-labelledby") {
            referred.push(' ');
            referred.push_str(&self.text_of(other, &mut seen));
        }
        if !referred.trim().is_empty() {
            return (collapse(&referred), false);
        }
        if let Some(label) = filled(node, "aria-label") {
            return (collapse(&label), false);
        }
        let own = collapse(&self.own_name(node, role));
        if !own.is_empty() {
            return (own, false);
        }
        if matches!(role, "none" | "generic") {
            return (String::new(), false);
        }
        if let Some(title) = filled(node, "title") {
            return (collapse(&title), true);
        }
        if matches!(tag(node), "input" | "textarea") {
            let hint = filled(node, "placeholder").or_else(|| filled(node, "aria-placeholder"));
            return (collapse(&hint.unwrap_or_default()), false);
        }
        (String::new(), false)
    }

    /// Returns the description of an element.
    fn description_of(&self, node: NodeRef, name: &str, is_titled: bool) -> String {
        let mut seen = HashSet::new();
        let mut referred = String::new();
        for other in self.referred(node, "aria-describedby") {
            referred.push(' ');
            referred.push_str(&self.text_of(other, &mut seen));
        }
        if !referred.trim().is_empty() {
            return collapse(&referred);
        }
        if let Some(described) = filled(node, "aria-description") {
            return collapse(&described);
        }
        let title = filled(node, "title").map(|title| collapse(&title));
        match title {
            Some(title) if !is_titled && title != name => title,
            _ => String::new(),
        }
    }

    /// Adds a node below a parent and returns its place.
    fn push(&mut self, parent: Option<usize>, mut ax: Ax) -> usize {
        let at = self.nodes.len();
        ax.parent = parent;
        self.nodes.push(ax);
        if let Some(parent) = parent {
            self.nodes[parent].children.push(at);
        }
        at
    }

    /// Returns a node with a role and nothing else.
    fn blank(&mut self, node: Option<NodeRef>, role: &str, is_internal: bool) -> Ax {
        let backend = node.map(|node| i64::from(self.agent.number_of(node)));
        let number = backend.unwrap_or_else(|| {
            self.made += 1;
            -self.made
        });
        Ax {
            number,
            role: role.to_owned(),
            is_internal,
            ignored: false,
            name: String::new(),
            description: String::new(),
            value: None,
            properties: Vec::new(),
            backend,
            children: Vec::new(),
            parent: None,
        }
    }

    /// Reports whether the nodes on both sides of one are text or flow as
    /// text does, so that space between them is seen.
    fn is_between_text(&self, nodes: &[NodeRef], at: usize) -> bool {
        let flows = |node: Option<&NodeRef>| {
            node.is_some_and(|node| {
                node.as_text().is_some()
                    || (node.kind() == Kind::Element
                        && self.web.style_of(*node).get(Property::DISPLAY).word()
                            == Some(Word::INLINE)
                        && !matches!(tag(*node), "input" | "select" | "textarea" | "button"))
            })
        };
        flows(at.checked_sub(1).and_then(|at| nodes.get(at))) && flows(nodes.get(at + 1))
    }

    /// Adds a run of text with the box it takes.
    fn add_text(&mut self, parent: usize, node: Option<NodeRef>, text: String, ignored: bool) {
        let mut ax = self.blank(node, "StaticText", true);
        ax.name = text.clone();
        ax.ignored = ignored;
        let at = self.push(Some(parent), ax);
        let mut inline = self.blank(None, "InlineTextBox", true);
        inline.name = text;
        inline.ignored = ignored;
        self.push(Some(at), inline);
    }

    /// Adds the text a pseudo-element adds, if any.
    fn add_generated(&mut self, parent: usize, node: NodeRef, key: PseudoKey, ignored: bool) {
        let text = self.generated(node, key);
        if !text.trim().is_empty() {
            let text = self.transformed(node, &collapse(&text));
            self.add_text(parent, None, text, ignored);
        }
    }

    /// Adds what is inside of a node below its place in the tree.
    fn add_children(&mut self, parent: usize, node: NodeRef, is_hidden: bool) {
        if node.kind() == Kind::Element {
            self.add_generated(parent, node, PseudoKey::Before, is_hidden);
        }
        let children = shown_children(node);
        for (at, child) in children.iter().copied().enumerate() {
            if let Some(text) = child.as_text() {
                let owner = child.parent().unwrap_or(node);
                let is_element = owner.kind() == Kind::Element;
                let kept = is_element
                    && self
                        .web
                        .style_of(owner)
                        .word(Property::WHITE_SPACE_COLLAPSE)
                        != Word::COLLAPSE;
                let text = text.to_string();
                let mut shown = if kept { text.clone() } else { collapse(&text) };
                if !kept {
                    let space = |one: char| one.is_ascii_whitespace();
                    if text.starts_with(space) && !self.after_space {
                        shown.insert(0, ' ');
                    }
                    if text.ends_with(space) && !shown.is_empty() && shown != " " {
                        shown.push(' ');
                    }
                }
                if shown.is_empty()
                    || (!kept && shown == " " && !self.is_between_text(&children, at))
                {
                    continue;
                }
                self.after_space = shown.ends_with(' ');
                let shown = self.transformed(owner, &shown);
                let ignored = is_hidden
                    || (is_element
                        && self.web.style_of(owner).word(Property::VISIBILITY) != Word::VISIBLE);
                self.last_text = Some(self.nodes.len());
                self.add_text(parent, Some(child), shown, ignored);
                if is_element && web::html::is_editable(owner) {
                    let made = self.last_text.map(|at| &mut self.nodes[at]);
                    if let Some(made) = made {
                        made.properties
                            .push(("editable", "token", "richtext".into()));
                    }
                }
            } else if child.kind() == Kind::Element {
                self.add_element(parent, child, is_hidden);
            }
        }
        if node.kind() == Kind::Element {
            self.add_generated(parent, node, PseudoKey::After, is_hidden);
        }
    }

    /// Adds an element and what is inside of it.
    fn add_element(&mut self, parent: usize, node: NodeRef, is_hidden: bool) {
        if self.is_gone(node) {
            return;
        }
        let aria_hidden = is_hidden
            || attribute(node, "aria-hidden").as_deref() == Some("true")
            || attribute(node, "inert").is_some();
        let ignored = aria_hidden || self.is_hidden(node);
        let focusable = web::html::is_focusable(node);
        let (native, is_native_internal) = native_role(node);
        let asked =
            asked_role(node).filter(|role| role != "none" || !(focusable || has_global_aria(node)));
        let (mut role, mut is_internal) = match asked {
            Some(role) => (role, false),
            None => (native.to_owned(), is_native_internal),
        };
        if tag(node) == "html" {
            role = "none".to_owned();
        }
        if role == "none" && matches!(tag(node), "iframe" | "frame")
            || matches!(tag(node), "iframe" | "frame")
                && attribute(node, "role").as_deref() == Some("presentation")
        {
            role = "IframePresentational".to_owned();
            is_internal = true;
        }
        if role == "generic" && !ignored && !focusable && self.is_mere_formatting(node) {
            self.add_children(parent, node, aria_hidden);
            return;
        }
        if tag(node) == "img" && is_in_rich_field(node) {
            self.after_space = false;
            self.last_text = None;
            return;
        }
        let display = self.web.style_of(node).get(Property::DISPLAY).word();
        let is_line = tag(node) == "br"
            || !matches!(
                display,
                Some(Word::INLINE | Word::CONTENTS | Word::INLINE_BLOCK)
            );
        let is_box = display == Some(Word::INLINE_BLOCK)
            || matches!(
                tag(node),
                "img" | "input" | "select" | "textarea" | "button"
            );
        if is_line {
            self.end_line();
        } else if is_box {
            self.after_space = true;
            self.last_text = None;
        }
        let mut ax = self.blank(Some(node), &role, is_internal);
        ax.ignored = ignored || role == "none";
        if ignored && role != "none" {
            ax.role = "none".to_owned();
        }
        if !ax.ignored {
            let (name, is_titled) = self.name_of(node, &role);
            ax.description = self.description_of(node, &name, is_titled);
            ax.name = name;
            self.describe(node, &role, focusable, &mut ax);
            self.describe_relations(node, &role, &mut ax);
        }
        let is_typed = matches!(tag(node), "input" | "textarea" | "select");
        let has_text_value = !ax.ignored
            && !is_typed
            && (matches!(role.as_str(), "textbox" | "searchbox")
                || attribute(node, "contenteditable").is_some_and(|value| value != "false"));
        let at = self.push(Some(parent), ax);
        match tag(node) {
            "iframe" | "frame" | "br" => {}
            "input" | "textarea" if matches!(role.as_str(), "textbox" | "searchbox") => {
                let value = value_of(node);
                if !value.is_empty() {
                    let inner = self.blank(None, "generic", false);
                    let inner = self.push(Some(at), inner);
                    self.add_text(inner, None, value, ignored);
                }
            }
            "input" | "img" | "textarea" => {}
            "select" if !is_list_box(node) => {
                let mut popup = self.blank(None, "MenuListPopup", true);
                popup.ignored = ignored;
                let popup = self.push(Some(at), popup);
                self.add_children(popup, node, aria_hidden);
            }
            _ => self.add_children(at, node, aria_hidden),
        }
        if is_line {
            self.end_line();
        } else if is_box {
            self.after_space = false;
            self.last_text = None;
        }
        if has_text_value {
            let texts = self.below(at).into_iter().map(|at| &self.nodes[at]);
            let texts = texts.filter(|ax| ax.role == "StaticText");
            let value: String = texts.map(|ax| ax.name.as_str()).collect();
            if !value.is_empty() {
                self.nodes[at].value = Some(value.into());
            }
        }
    }

    /// Reports whether an element only changes how text looks, so that the tree
    /// has what is inside of it in its place.
    fn is_mere_formatting(&self, node: NodeRef) -> bool {
        let is_plain = matches!(
            tag(node),
            "abbr"
                | "b"
                | "bdi"
                | "big"
                | "cite"
                | "font"
                | "i"
                | "kbd"
                | "q"
                | "s"
                | "samp"
                | "small"
                | "span"
                | "u"
                | "var"
        );
        let says_something = node.as_element().is_some_and(|element| {
            element.attributes().iter().any(|one| {
                let name = one.qualified().as_str();
                name.starts_with("aria-")
                    || matches!(
                        name,
                        "id" | "role" | "title" | "tabindex" | "contenteditable"
                    )
            })
        });
        is_plain
            && self.wanted != Some(node)
            && !says_something
            && node.shadow().is_none()
            && self.web.style_of(node).get(Property::DISPLAY).word() == Some(Word::INLINE)
    }

    /// Takes the space at the end of a line away, as the next line starts.
    fn end_line(&mut self) {
        self.after_space = true;
        let Some(at) = self.last_text.take() else {
            return;
        };
        let inner = self.nodes[at].children.clone();
        for at in std::iter::once(at).chain(inner) {
            let text = &mut self.nodes[at].name;
            if text.ends_with(' ') {
                text.pop();
            }
        }
        if self.nodes[at].name.is_empty()
            && let Some(parent) = self.nodes[at].parent
        {
            self.nodes[parent].children.retain(|child| *child != at);
        }
    }

    /// Writes down the value and the states of an element.
    fn describe(&self, node: NodeRef, role: &str, focusable: bool, ax: &mut Ax) {
        let is_control = matches!(tag(node), "input" | "textarea" | "select" | "button");
        let is_disabled =
            css::is_disabled(node) || attribute(node, "aria-disabled").as_deref() == Some("true");
        let mut add = |name: &'static str, kind: &'static str, value: Json| {
            ax.properties.push((name, kind, value));
        };
        if is_disabled {
            add("disabled", "boolean", true.into());
        }
        let in_list = tag(node) == "option"
            && node.ancestors().any(|one| tag(one) == "select")
            && !is_disabled;
        if focusable || in_list {
            add("focusable", "booleanOrUndefined", true.into());
        }
        if self.focused == Some(node) {
            add("focused", "booleanOrUndefined", true.into());
        }
        if web::html::is_editable(node) && !is_control {
            add("editable", "token", "richtext".into());
            add("settable", "booleanOrUndefined", true.into());
        }
        let is_text_field =
            matches!(role, "textbox" | "searchbox") || (role == "combobox" && tag(node) == "input");
        if is_text_field && is_control {
            add("editable", "token", "plaintext".into());
            add("settable", "booleanOrUndefined", true.into());
        }
        if is_text_field {
            let is_multiline = tag(node) == "textarea"
                || (!is_control && web::html::is_editable(node))
                || attribute(node, "aria-multiline").as_deref() == Some("true");
            add("multiline", "boolean", is_multiline.into());
        }
        let flag = |name: &str| attribute(node, name).as_deref() == Some("true");
        let read_only = (is_text_field || role == "spinbutton")
            && is_control
            && attribute(node, "readonly").is_some();
        if read_only || flag("aria-readonly") {
            add("readonly", "boolean", true.into());
        }
        if (is_control && attribute(node, "required").is_some()) || flag("aria-required") {
            add("required", "boolean", true.into());
        }
        if let Some(invalid) = filled(node, "aria-invalid") {
            add("invalid", "token", invalid.into());
        }
        if matches!(
            role,
            "checkbox" | "radio" | "switch" | "menuitemcheckbox" | "menuitemradio"
        ) {
            let checked = if tag(node) == "input" {
                let mixed = web::info::info(node).is_some_and(|info| info.indeterminate.get());
                match (mixed && role == "checkbox", web::form::is_checked(node)) {
                    (true, _) => "mixed".to_owned(),
                    (false, checked) => checked.to_string(),
                }
            } else {
                attribute(node, "aria-checked").unwrap_or_else(|| "false".to_owned())
            };
            add("checked", "tristate", checked.into());
        }
        if let Some(pressed) = filled(node, "aria-pressed") {
            add("pressed", "tristate", pressed.into());
        }
        if tag(node) == "option" {
            add(
                "selected",
                "booleanOrUndefined",
                web::form::is_selected(node).into(),
            );
        } else if let Some(selected) = filled(node, "aria-selected") {
            add(
                "selected",
                "booleanOrUndefined",
                (selected == "true").into(),
            );
        }
        if tag(node) == "summary" {
            let is_open = node
                .parent()
                .is_some_and(|parent| attribute(parent, "open").is_some());
            add("expanded", "booleanOrUndefined", is_open.into());
        } else if let Some(expanded) = filled(node, "aria-expanded") {
            add(
                "expanded",
                "booleanOrUndefined",
                (expanded == "true").into(),
            );
        } else if tag(node) == "select" && role == "combobox" {
            add("expanded", "booleanOrUndefined", false.into());
        }
        if let Some(popup) = filled(node, "aria-haspopup") {
            add("hasPopup", "token", popup.into());
        } else if tag(node) == "select" && role == "combobox" {
            add("hasPopup", "token", "menu".into());
        }
        if role == "heading" {
            let own = match tag(node) {
                "h1" => 1,
                "h3" => 3,
                "h4" => 4,
                "h5" => 5,
                "h6" => 6,
                _ => 2,
            };
            let level = filled(node, "aria-level").and_then(|level| level.parse().ok());
            add("level", "integer", level.unwrap_or(own).into());
        } else if let Some(level) =
            filled(node, "aria-level").and_then(|level| level.parse::<i64>().ok())
        {
            add("level", "integer", level.into());
        }
        if role == "link"
            && let Some(href) = attribute(node, "href")
        {
            let base = self.web.base_url(node.owner());
            let url = url::Url::parse(&href, Some(&base)).map_or(href, |url| url.to_string());
            add("url", "string", url.into());
        }
        for (name, property, kind) in [
            ("aria-autocomplete", "autocomplete", "token"),
            ("aria-keyshortcuts", "keyshortcuts", "string"),
            ("aria-valuetext", "valuetext", "string"),
        ] {
            if let Some(value) = filled(node, name) {
                add(property, kind, value.into());
            }
        }
        let turned = filled(node, "aria-orientation")
            .or_else(|| (role == "menu").then(|| "vertical".to_owned()));
        if let Some(turned) = turned {
            add("orientation", "token", turned.into());
        }
        if role != "generic"
            && let Some(value) = filled(node, "aria-roledescription")
        {
            add("roledescription", "string", value.into());
        }
        for (name, property) in [
            ("aria-modal", "modal"),
            ("aria-multiselectable", "multiselectable"),
            ("aria-busy", "busy"),
        ] {
            if flag(name) {
                add(property, "boolean", true.into());
            }
        }
        if tag(node) == "select" && attribute(node, "multiple").is_some() {
            add("multiselectable", "boolean", true.into());
        }
        if matches!(
            role,
            "slider" | "spinbutton" | "progressbar" | "meter" | "scrollbar" | "separator"
        ) {
            let number = |names: [&str; 2]| {
                names
                    .iter()
                    .find_map(|name| filled(node, name))
                    .and_then(|value| value.trim().parse::<f64>().ok())
            };
            if let Some(low) = number(["aria-valuemin", "min"]) {
                add("valuemin", "number", low.into());
            }
            if let Some(high) = number(["aria-valuemax", "max"]) {
                add("valuemax", "number", high.into());
            }
        }
        ax.value = match tag(node) {
            "textarea" => Some(value_of(node)),
            "input" if matches!(role, "textbox" | "searchbox" | "combobox") => {
                let value = value_of(node);
                Some(match control_type(node) == "password" {
                    true => "\u{2022}".repeat(value.chars().count()),
                    false => value,
                })
            }
            "input" if matches!(role, "slider" | "spinbutton") => Some(value_of(node)),
            "select" if role == "combobox" => Some(chosen_text(node)),
            _ => filled(node, "aria-valuenow"),
        }
        .filter(|value| !value.is_empty())
        .map(|value| match value.parse::<f64>() {
            Ok(number) if matches!(role, "slider" | "spinbutton" | "progressbar" | "meter") => {
                number.into()
            }
            _ => value.into(),
        });
    }

    /// Writes down how changes inside of an element are told, and what else
    /// the element refers to.
    fn describe_relations(&self, node: NodeRef, role: &str, ax: &mut Ax) {
        let mut add = |name: &'static str, kind: &'static str, value: Json| {
            ax.properties.push((name, kind, value));
        };
        let (live, atomic) = match role {
            "alert" => (Some("assertive"), true),
            "status" => (Some("polite"), true),
            "log" => (Some("polite"), false),
            _ => (None, false),
        };
        if let Some(live) = filled(node, "aria-live").or_else(|| live.map(str::to_owned)) {
            add("live", "token", live.into());
        }
        let told = attribute(node, "aria-atomic").map_or(atomic, |value| value == "true");
        if told {
            add("atomic", "boolean", true.into());
        }
        if let Some(relevant) = filled(node, "aria-relevant") {
            add("relevant", "tokenList", relevant.into());
        }
        if let Some(details) = filled(node, "aria-details") {
            add("details", "idrefList", details.into());
        }
        let is_invalid = filled(node, "aria-invalid").is_some_and(|value| value != "false");
        if is_invalid && let Some(message) = filled(node, "aria-errormessage") {
            add("errormessage", "idrefList", message.into());
        }
    }

    /// Builds the tree of a document.
    fn build(&mut self, document: NodeRef) {
        let mut root = self.blank(Some(document), "RootWebArea", true);
        let title = document
            .descendants()
            .find(|node| tag(*node) == "title")
            .map(|title| collapse(&web::form::own_text(title)));
        root.name = title.unwrap_or_default();
        root.properties
            .push(("focusable", "booleanOrUndefined", true.into()));
        if self.focused.is_none() {
            root.properties
                .push(("focused", "booleanOrUndefined", true.into()));
        }
        let url = self.web.base_url(document).to_string();
        root.properties.push(("url", "string", url.into()));
        let root = self.push(None, root);
        self.add_children(root, document, false);
    }

    /// Returns a node as the protocol writes it.
    fn show(&self, at: usize, frame: &str) -> Json {
        let ax = &self.nodes[at];
        let kind = if ax.is_internal {
            "internalRole"
        } else {
            "role"
        };
        let mut shown = object! {
            "nodeId": ax.number.to_string(),
            "ignored": ax.ignored,
            "role": object! { "type": kind, "value": ax.role.clone() },
        };
        if let Some(backend) = ax.backend {
            shown.set("backendDOMNodeId", backend);
        }
        match ax.parent {
            Some(parent) => shown.set("parentId", self.nodes[parent].number.to_string()),
            None => shown.set("frameId", frame.to_owned()),
        }
        let children = ax.children.iter();
        let children = children.map(|child| Json::from(self.nodes[*child].number.to_string()));
        shown.set("childIds", Json::Array(children.collect()));
        if ax.ignored {
            return shown;
        }
        shown.set(
            "name",
            object! { "type": "computedString", "value": ax.name.clone() },
        );
        if !ax.description.is_empty() {
            let value = ax.description.clone();
            shown.set(
                "description",
                object! { "type": "computedString", "value": value },
            );
        }
        if let Some(value) = &ax.value {
            let kind = match value.as_str() {
                Some(_) => "string",
                None => "number",
            };
            shown.set("value", object! { "type": kind, "value": value.clone() });
        }
        let properties = ax.properties.iter().map(|(name, kind, value)| {
            let value = object! { "type": *kind, "value": value.clone() };
            object! { "name": *name, "value": value }
        });
        shown.set("properties", Json::Array(properties.collect()));
        shown
    }

    /// Returns the places of a node and of all below it, in the order of the
    /// document.
    fn below(&self, at: usize) -> Vec<usize> {
        let mut found = Vec::new();
        let mut left = vec![at];
        while let Some(at) = left.pop() {
            found.push(at);
            left.extend(self.nodes[at].children.iter().rev());
        }
        found
    }

    /// Returns the place of the node that stands for a node of the document.
    fn place_of(&self, node: NodeRef) -> Option<usize> {
        let number = i64::from(self.agent.number_of(node));
        self.nodes.iter().position(|ax| ax.number == number)
    }
}

/// Reports whether an element is inside of a text field that is edited as
/// rich text, where pictures are not told of.
fn is_in_rich_field(node: NodeRef) -> bool {
    node.ancestors().any(|one| {
        attribute(one, "role").as_deref() == Some("textbox")
            && attribute(one, "contenteditable").is_some_and(|value| value != "false")
    })
}

/// Returns the text of the option that a list shows as chosen.
fn chosen_text(select: NodeRef) -> String {
    let chosen = select
        .descendants()
        .find(|node| tag(*node) == "option" && web::form::is_selected(*node));
    chosen.map_or_else(String::new, |option| {
        filled(option, "label").unwrap_or_else(|| web::select::option_text(option))
    })
}

/// Returns a list of nodes as an answer.
fn nodes(builder: &Builder, places: impl IntoIterator<Item = usize>, frame: &str) -> Json {
    let list = places.into_iter().map(|at| builder.show(at, frame));
    object! { "nodes": Json::Array(list.collect()) }
}

/// Returns the place of the window a command is about.
///
/// # Errors
///
/// Fails when the command names a frame there is not.
fn place(agent: &Agent, session: &Session, params: &Json) -> Result<u32, Failure> {
    match params.get("frameId").as_str() {
        Some("") | None => Ok(session.place),
        Some(_) => agent.place_in(session, params),
    }
}

/// Runs a command of the `Accessibility` domain.
pub fn run(agent: &Agent, session: &Session, name: &str, params: &Json) -> Answer {
    if matches!(name, "enable" | "disable") {
        return Ok(nothing());
    }
    let of_node = matches!(
        name,
        "queryAXTree" | "getPartialAXTree" | "getAXNodeAndAncestors"
    );
    let has_node = ["nodeId", "backendNodeId", "objectId"]
        .iter()
        .any(|key| params.get(key).as_str().is_some() || params.get(key).as_i64().is_some());
    let target = match of_node && has_node {
        true => Some(agent.node_in(params)?),
        false => None,
    };
    let document = match target {
        Some(node) if node.kind() == Kind::Document => node,
        Some(node) => node.owner(),
        None => {
            let window = agent.window_at(place(agent, session, params)?);
            let scope = window.and_then(|window| agent.web().scope_of(window));
            match scope {
                Some(scope) => scope.document(),
                None => return fail("Document is not available"),
            }
        }
    };
    let frame = agent
        .web()
        .global_for(document)
        .map_or_else(String::new, |window| {
            agent.frame_id(agent.web().place_number(window))
        });
    agent.web().run_frame();
    agent.web().settle_media();
    let mut builder = Builder::new(agent, document);
    builder.wanted = target;
    builder.build(document);
    match name {
        "getFullAXTree" => {
            let limit = params.get("depth").as_i64();
            let places = builder.below(0).into_iter().filter(|at| {
                let Some(limit) = limit else { return true };
                let mut depth = 0;
                let mut at = *at;
                while let Some(parent) = builder.nodes[at].parent {
                    depth += 1;
                    at = parent;
                }
                depth <= limit
            });
            Ok(nodes(&builder, places, &frame))
        }
        "getRootAXNode" => Ok(object! { "node": builder.show(0, &frame) }),
        "getChildAXNodes" => {
            let wanted = text(params, "id")?;
            let found = builder
                .nodes
                .iter()
                .find(|ax| ax.number.to_string() == wanted);
            let Some(found) = found else {
                return fail("Invalid ID");
            };
            Ok(nodes(&builder, found.children.iter().copied(), &frame))
        }
        "queryAXTree" => {
            let Some(target) = target else {
                return fail("Either nodeId, backendNodeId or objectId must be specified");
            };
            let start = match target.kind() {
                Kind::Document => Some(0),
                _ => builder.place_of(target),
            };
            let wanted_name = params.get("accessibleName").as_str();
            let wanted_role = params.get("role").as_str();
            let found = start.map(|at| builder.below(at)).unwrap_or_default();
            let found = found.into_iter().filter(|at| {
                let ax = &builder.nodes[*at];
                wanted_name.is_none_or(|name| ax.name == name)
                    && wanted_role.is_none_or(|role| ax.role == role)
            });
            Ok(nodes(&builder, found, &frame))
        }
        "getPartialAXTree" | "getAXNodeAndAncestors" => {
            let at = target.and_then(|node| builder.place_of(node)).unwrap_or(0);
            let mut places = vec![at];
            let has_relatives = params.get("fetchRelatives").as_bool() != Some(false);
            if has_relatives || name == "getAXNodeAndAncestors" {
                let mut up = at;
                while let Some(parent) = builder.nodes[up].parent {
                    places.push(parent);
                    up = parent;
                }
            }
            if has_relatives && name == "getPartialAXTree" {
                places.extend(builder.nodes[at].children.iter().copied());
            }
            Ok(nodes(&builder, places, &frame))
        }
        _ => unknown(&format!("Accessibility.{name}")),
    }
}
