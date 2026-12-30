//! Builds the document from tokens.

use crate::foreign;
use crate::marker;
use crate::quirks::quirks_of;
use crate::sanitize::{Action, Name, Sanitizer};
use crate::token::{RCDATA_NAMES, State, Tag, Token, Tokenizer};
use dom::{Atom, FastMap, Kind, Mode, Namespace, Node, NodeRef, Quirks, ShadowOptions, Tree, name};
use gc::{Heap, Marker, Trace};
use std::rc::Rc;

/// Choices that change what markup means.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Whether scripts run, so that `noscript` holds only text.
    pub scripting: bool,
    /// Whether templates may declare shadow roots.
    pub shadow_roots: bool,
    /// Whether the document comes from a `srcdoc` attribute, which needs no
    /// doctype.
    pub srcdoc: bool,
}

/// Why the parser stopped.
#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// All input so far was used.
    NeedInput,
    /// A script element is complete and may have to run first.
    Script(NodeRef),
    /// Nodes have to be taken out of the document before anything else.
    Remove,
    /// The document is complete.
    Done,
}

/// The insertion modes of the HTML standard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// Which elements end the search for an open element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

/// A formatting element that is reopened after misnested tags.
struct Format {
    /// The element.
    node: NodeRef,
    /// The tag it was made from.
    tag: Tag,
}

/// An open template whose content goes into a part of the document.
struct Patch {
    /// The template, which is in no document.
    template: NodeRef,
    /// The node its content goes into.
    target: NodeRef,
    /// The marker at the start of the part.
    start: NodeRef,
    /// The marker at the end of the part, if there is one.
    end: Option<NodeRef>,
    /// The namespace of its content.
    namespace: Namespace,
}

/// How many of the nodes that were added last are asked whether one is among
/// them.
const RECENT: usize = 8;

/// A place for a node: the node it goes into and the one it comes before.
type Place = (NodeRef, Option<NodeRef>);

/// An open element that does not become a part of the document.
struct Shade {
    /// Whether what is inside goes where the element would have been.
    is_open: bool,
    /// Where the element would have been, unless that is not known yet.
    place: Option<Place>,
}

/// Turns input into a document, step by step.
///
/// The owner must trace the parser while it is alive, because it refers to
/// nodes that may not be in the document.
pub struct Parser {
    /// Cuts the input into tokens.
    tokenizer: Tokenizer,
    /// Everything else.
    builder: Builder,
}

unsafe impl Trace for Parser {
    fn trace(&self, marker: &mut Marker) {
        self.builder.document.trace(marker);
        self.builder.stack.trace(marker);
        self.builder.head.trace(marker);
        self.builder.form.trace(marker);
        self.builder.context.trace(marker);
        self.builder.script.trace(marker);
        self.builder.unfinished.trace(marker);
        self.builder.added.trace(marker);
        for (control, form) in &self.builder.owned {
            control.trace(marker);
            form.trace(marker);
        }
        self.builder.removed.trace(marker);
        for patch in &self.builder.patches {
            patch.template.trace(marker);
            patch.target.trace(marker);
            patch.start.trace(marker);
            patch.end.trace(marker);
        }
        for (node, shade) in &self.builder.shades {
            node.trace(marker);
            if let Some((parent, before)) = shade.place {
                parent.trace(marker);
                before.trace(marker);
            }
        }
        for node in self.builder.grown.keys() {
            node.trace(marker);
        }
        for format in self.builder.formatting.iter().flatten() {
            format.node.trace(marker);
        }
    }
}

/// The state of tree construction.
struct Builder {
    /// The document being built.
    document: NodeRef,
    /// Choices of the caller.
    options: Options,
    /// Open elements, the current one last.
    stack: Vec<NodeRef>,
    /// Active formatting elements; `None` is a marker.
    formatting: Vec<Option<Format>>,
    /// The insertion mode.
    phase: Phase,
    /// The mode to return to from text modes.
    original: Phase,
    /// Modes of the open templates.
    templates: Vec<Phase>,
    /// The `head` element.
    head: Option<NodeRef>,
    /// The open form.
    form: Option<NodeRef>,
    /// The element whose content a fragment is.
    context: Option<NodeRef>,
    /// Whether a frameset may still replace the body.
    frameset_ok: bool,
    /// Whether content goes in front of the open table.
    foster: bool,
    /// Whether a line feed at the start of the next text is dropped.
    skip_newline: bool,
    /// Text seen inside a table.
    table_text: String,
    /// The tokenizer state asked for by the last token.
    switch: Option<State>,
    /// The script completed by the last token.
    script: Option<NodeRef>,
    /// The script the input ended inside of.
    unfinished: Option<NodeRef>,
    /// Nodes the host was not told about yet.
    added: Vec<NodeRef>,
    /// Controls outside of the form that was open when they were added, with
    /// that form, which the host was not told about yet.
    owned: Vec<(NodeRef, NodeRef)>,
    /// The open templates whose content goes into a part of the document.
    patches: Vec<Patch>,
    /// Nodes the host has to take out of the document.
    removed: Vec<NodeRef>,
    /// Says what is left out, if something is.
    filter: Option<Rc<Sanitizer>>,
    /// The elements that are left out.
    shades: FastMap<NodeRef, Shade>,
    /// Whether the nodes go right to where the owner wants them.
    is_live: bool,
    /// Whether the node all others were to come before is not there anymore.
    is_lost: bool,
    /// The text nodes that were there and grew since the owner asked last, with
    /// what they held before.
    grown: FastMap<NodeRef, String>,
    /// Whether the end was reached.
    done: bool,
}

impl Parser {
    /// Creates a parser that fills `document`.
    pub fn new(document: NodeRef, options: Options) -> Self {
        Parser {
            tokenizer: Tokenizer::new(),
            builder: Builder {
                document,
                options,
                stack: Vec::with_capacity(32),
                formatting: Vec::new(),
                phase: Phase::Initial,
                original: Phase::Initial,
                templates: Vec::new(),
                head: None,
                form: None,
                context: None,
                frameset_ok: true,
                foster: false,
                skip_newline: false,
                table_text: String::new(),
                switch: None,
                script: None,
                unfinished: None,
                added: Vec::new(),
                owned: Vec::new(),
                patches: Vec::new(),
                removed: Vec::new(),
                filter: None,
                shades: FastMap::default(),
                is_live: false,
                is_lost: false,
                grown: FastMap::default(),
                done: false,
            },
        }
    }

    /// Creates a parser for markup inside `context`. The result ends up in the
    /// root element of a new document.
    ///
    /// # Panics
    ///
    /// Panics when `context` is not an element.
    pub fn fragment(heap: &Heap, context: NodeRef, options: Options) -> Self {
        let document = Node::document(heap, Mode::Html);
        let quirks = context
            .owner()
            .as_document()
            .map_or(Quirks::No, |owner| owner.quirks.get());
        document
            .as_document()
            .expect("just made")
            .quirks
            .set(quirks);
        let mut parser = Parser::new(document, options);
        let builder = &mut parser.builder;
        let root = Node::html(heap, document, name::html);
        document.append(root);
        builder.stack.push(root);
        builder.context = Some(context);
        let element = context.as_element().expect("the context is an element");
        if element.namespace == Namespace::Html {
            let local = element.local;
            let raw = [
                name::style,
                name::xmp,
                name::iframe,
                name::noembed,
                name::noframes,
            ];
            let state = if RCDATA_NAMES.contains(&local) {
                State::Rcdata
            } else if raw.contains(&local) || (local == name::noscript && options.scripting) {
                State::Rawtext
            } else if local == name::script {
                State::Script
            } else if local == name::plaintext {
                State::Plaintext
            } else {
                State::Data
            };
            parser.tokenizer.set_state(state);
            if local == name::template {
                builder.templates.push(Phase::InTemplate);
            }
        }
        builder.reset_phase();
        builder.form = std::iter::once(context)
            .chain(context.ancestors())
            .find(|node| node.is_html(name::form));
        parser
    }

    /// Creates a parser for markup inside `context` whose nodes go right into
    /// `parent`, before one of its children or at the end.
    ///
    /// # Panics
    ///
    /// Panics when `context` is not an element.
    pub fn live(
        heap: &Heap,
        context: NodeRef,
        (parent, before): (NodeRef, Option<NodeRef>),
        options: Options,
    ) -> Self {
        let mut parser = Parser::fragment(heap, context, options);
        let root = parser.builder.stack[0];
        let shade = Shade {
            is_open: true,
            place: Some((parent, before)),
        };
        parser.builder.shades.insert(root, shade);
        parser.builder.is_live = true;
        parser
    }

    /// Leaves out what a configuration does not allow.
    pub fn sanitize(&mut self, filter: Option<Rc<Sanitizer>>) {
        self.builder.filter = filter;
    }

    /// Reports whether something could not be put before the node all was to
    /// come before, because that is not there anymore.
    pub fn is_lost(&self) -> bool {
        self.builder.is_lost
    }

    /// Returns the style sheet whose end was not read yet.
    pub fn open_style(&self) -> Option<NodeRef> {
        let current = self.builder.stack.last().copied();
        current.filter(|node| node.is_html(name::style))
    }

    /// Returns the script whose end was not read yet.
    pub fn open_script(&self) -> Option<NodeRef> {
        self.builder
            .stack
            .last()
            .copied()
            .filter(|node| node.is_html(name::script) || is_svg_script(*node))
    }

    /// Returns the text nodes that were there and grew since this was asked
    /// last, with what they held before. Only a parser that puts nodes right
    /// where they belong knows.
    pub fn take_grown(&mut self) -> Vec<(NodeRef, String)> {
        self.builder.grown.drain().collect()
    }

    /// Returns the document being built.
    pub fn document(&self) -> NodeRef {
        self.builder.document
    }

    /// Returns the tokenizer, to add input or write at the insertion point.
    pub fn tokenizer(&mut self) -> &mut Tokenizer {
        &mut self.tokenizer
    }

    /// Returns the script the input ended inside of, which does not run.
    pub fn unfinished(&self) -> Option<NodeRef> {
        self.builder.unfinished
    }

    /// Reports whether an element is open: its end was not read yet.
    pub fn is_open(&self, node: NodeRef) -> bool {
        self.builder.stack.contains(&node)
    }

    /// Returns the nodes inserted since this was asked last.
    pub fn take_added(&mut self) -> Vec<NodeRef> {
        std::mem::take(&mut self.builder.added)
    }

    /// Returns the controls that belong to a form although they are not inside
    /// of it, with that form, inserted since this was asked last.
    pub fn take_owned(&mut self) -> Vec<(NodeRef, NodeRef)> {
        std::mem::take(&mut self.builder.owned)
    }

    /// Adds input at the end.
    pub fn feed(&mut self, text: &str) {
        self.tokenizer.feed(text);
    }

    /// Says that no more input will come.
    pub fn finish(&mut self) {
        self.tokenizer.finish();
    }

    /// Returns the nodes to take out of the document, in order.
    pub fn take_removed(&mut self) -> Vec<NodeRef> {
        std::mem::take(&mut self.builder.removed)
    }

    /// Builds to the end of the input without a page that follows it.
    pub fn run_through(&mut self, heap: &Heap) {
        loop {
            match self.run(heap) {
                Step::Done => return,
                Step::Remove => self.take_removed().into_iter().for_each(Tree::detach),
                Step::NeedInput | Step::Script(_) => {}
            }
        }
    }

    /// Builds until input runs out, a script is complete or the end is
    /// reached.
    pub fn run(&mut self, heap: &Heap) -> Step {
        loop {
            if self.builder.done {
                return Step::Done;
            }
            let node = self.builder.adjusted();
            let cdata = node.is_some_and(|node| self.builder.content_of(node) != Namespace::Html);
            let Some(token) = self.tokenizer.next(cdata) else {
                return Step::NeedInput;
            };
            self.builder.process(heap, token);
            if let Some(state) = self.builder.switch.take() {
                self.tokenizer.set_state(state);
            }
            if !self.builder.removed.is_empty() {
                return Step::Remove;
            }
            let script = self.builder.script.take();
            if let Some(script) = script.filter(|script| self.builder.is_shown(*script)) {
                return Step::Script(script);
            }
        }
    }
}

/// Reports whether an element is in the HTML namespace.
fn in_html(node: NodeRef) -> bool {
    node.as_element()
        .is_some_and(|element| element.namespace == Namespace::Html)
}

/// Returns the name of an HTML element, or the empty name for others.
fn html_name(node: NodeRef) -> Atom {
    match node.as_element() {
        Some(element) if element.namespace == Namespace::Html => element.local,
        _ => Atom::EMPTY,
    }
}

/// Reports whether text inside the element is parsed as HTML text.
fn is_mathml_text(node: NodeRef) -> bool {
    node.as_element().is_some_and(|element| {
        element.namespace == Namespace::MathMl
            && [name::mi, name::mo, name::mn, name::ms, name::mtext].contains(&element.local)
    })
}

/// Reports whether nothing may be put in the place of markers in a MathML
/// element, since it would be read in another way there.
fn refuses_patches(node: NodeRef) -> bool {
    is_mathml_text(node)
        || node
            .as_element()
            .is_some_and(|element| element.local == name::annotation_xml)
}

/// Reports whether the element holds HTML although it is foreign.
fn is_html_point(node: NodeRef) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    match element.namespace {
        Namespace::Svg => [name::foreignObject, name::desc, name::title].contains(&element.local),
        Namespace::MathMl if element.local == name::annotation_xml => {
            element.attribute(name::encoding).is_some_and(|encoding| {
                encoding.eq_ignore_ascii_case("text/html")
                    || encoding.eq_ignore_ascii_case("application/xhtml+xml")
            })
        }
        _ => false,
    }
}

/// Names of HTML elements with parsing rules of their own.
const SPECIAL: [Atom; 82] = [
    name::address,
    name::applet,
    name::area,
    name::article,
    name::aside,
    name::base,
    name::basefont,
    name::bgsound,
    name::blockquote,
    name::body,
    name::br,
    name::button,
    name::caption,
    name::center,
    name::col,
    name::colgroup,
    name::dd,
    name::details,
    name::dir,
    name::div,
    name::dl,
    name::dt,
    name::embed,
    name::fieldset,
    name::figcaption,
    name::figure,
    name::footer,
    name::form,
    name::frame,
    name::frameset,
    name::h1,
    name::h2,
    name::h3,
    name::h4,
    name::h5,
    name::h6,
    name::head,
    name::header,
    name::hgroup,
    name::hr,
    name::html,
    name::iframe,
    name::img,
    name::input,
    name::keygen,
    name::li,
    name::link,
    name::listing,
    name::main,
    name::marquee,
    name::menu,
    name::meta,
    name::nav,
    name::noembed,
    name::noframes,
    name::noscript,
    name::object,
    name::ol,
    name::p,
    name::param,
    name::plaintext,
    name::pre,
    name::script,
    name::search,
    name::section,
    name::select,
    name::source,
    name::style,
    name::summary,
    name::table,
    name::tbody,
    name::td,
    name::template,
    name::textarea,
    name::tfoot,
    name::th,
    name::thead,
    name::title,
    name::tr,
    name::track,
    name::ul,
    name::xmp,
];

/// Reports whether an element has parsing rules of its own.
fn is_special(node: NodeRef) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    match element.namespace {
        Namespace::Html => element.local == name::wbr || SPECIAL.contains(&element.local),
        Namespace::MathMl => is_mathml_text(node) || element.local == name::annotation_xml,
        Namespace::Svg => is_html_point(node),
        _ => false,
    }
}

/// Reports whether an element ends a search in the default scope.
fn bounds_scope(node: NodeRef) -> bool {
    let local = html_name(node);
    if local.is_empty() {
        return is_special(node);
    }
    [
        name::applet,
        name::caption,
        name::html,
        name::table,
        name::td,
        name::th,
        name::marquee,
        name::object,
        name::select,
        name::template,
    ]
    .contains(&local)
}

/// Heading names.
const HEADINGS: [Atom; 6] = [name::h1, name::h2, name::h3, name::h4, name::h5, name::h6];

/// Elements whose end tag may be left out.
const IMPLIED: [Atom; 10] = [
    name::dd,
    name::dt,
    name::li,
    name::optgroup,
    name::option,
    name::p,
    name::rb,
    name::rp,
    name::rt,
    name::rtc,
];

/// Elements that content of a table goes in front of.
const TABLE_PARTS: [Atom; 5] = [name::table, name::tbody, name::tfoot, name::thead, name::tr];

/// Reports whether HTML treats the character as white space.
fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// Splits text into its leading white space and the rest.
fn split_space(text: &str) -> (&str, &str) {
    text.split_at(text.len() - text.trim_start_matches(is_space).len())
}

/// Reports whether an `input` tag makes a hidden field.
fn is_hidden_input(tag: &Tag) -> bool {
    tag.attribute(name::type_)
        .is_some_and(|value| value.eq_ignore_ascii_case("hidden"))
}

/// What is left of a token: `Some` when it has to be processed again.
type Again<'a> = Option<Token<'a>>;

impl Builder {
    /// Returns the innermost open element.
    ///
    /// # Panics
    ///
    /// Panics when nothing is open.
    fn current(&self) -> NodeRef {
        *self.stack.last().expect("an element is open")
    }

    /// Returns the name of the innermost open element if it is HTML.
    fn current_name(&self) -> Atom {
        self.stack
            .last()
            .map_or(Atom::EMPTY, |node| html_name(*node))
    }

    /// Returns the element whose content comes next.
    fn adjusted(&self) -> Option<NodeRef> {
        match self.context {
            Some(context) if self.stack.len() == 1 => Some(context),
            _ => self.stack.last().copied(),
        }
    }

    /// Returns where the content of an open template goes, if that is into a
    /// part of the document.
    fn patch_of(&self, template: NodeRef) -> Option<&Patch> {
        self.patches
            .iter()
            .rfind(|patch| patch.template == template)
    }

    /// Returns the namespace that what is in an open element belongs to.
    fn content_of(&self, node: NodeRef) -> Namespace {
        match self.patch_of(node) {
            Some(patch) => patch.namespace,
            None => node
                .as_element()
                .map_or(Namespace::Html, |element| element.namespace),
        }
    }

    /// Handles a token completely.
    fn process(&mut self, heap: &Heap, token: Token) {
        let mut token = token;
        if std::mem::take(&mut self.skip_newline)
            && let Token::Text(text) = token
        {
            let rest = text.strip_prefix('\n').unwrap_or(text);
            if rest.is_empty() {
                return;
            }
            token = Token::Text(rest);
        }
        let mut next = Some(token);
        while let Some(token) = next {
            next = if self.is_foreign(&token) {
                self.foreign(heap, token)
            } else {
                self.by_phase(heap, token)
            };
        }
    }

    /// Decides whether the rules for foreign content apply.
    fn is_foreign(&self, token: &Token) -> bool {
        let Some(node) = self.adjusted() else {
            return false;
        };
        if self.content_of(node) == Namespace::Html {
            return false;
        }
        match token {
            Token::End0fInput => false,
            Token::Text(_) | Token::Null => !is_mathml_text(node) && !is_html_point(node),
            Token::Start(tag) => {
                let glyph = tag.name == name::mglyph || tag.name == name::malignmark;
                let annotation = node.as_element().is_some_and(|element| {
                    element.namespace == Namespace::MathMl && element.local == name::annotation_xml
                });
                !((is_mathml_text(node) && !glyph)
                    || (annotation && tag.name == name::svg)
                    || is_html_point(node))
            }
            _ => true,
        }
    }

    /// Handles a token by the rules of the insertion mode.
    fn by_phase<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match self.phase {
            Phase::Initial => self.initial(heap, token),
            Phase::BeforeHtml => self.before_html(heap, token),
            Phase::BeforeHead => self.before_head(heap, token),
            Phase::InHead => self.in_head(heap, token),
            Phase::InHeadNoscript => self.in_head_noscript(heap, token),
            Phase::AfterHead => self.after_head(heap, token),
            Phase::InBody => self.in_body(heap, token),
            Phase::Text => self.text(heap, token),
            Phase::InTable => self.in_table(heap, token),
            Phase::InTableText => self.in_table_text(heap, token),
            Phase::InCaption => self.in_caption(heap, token),
            Phase::InColumnGroup => self.in_column_group(heap, token),
            Phase::InTableBody => self.in_table_body(heap, token),
            Phase::InRow => self.in_row(heap, token),
            Phase::InCell => self.in_cell(heap, token),
            Phase::InTemplate => self.in_template(heap, token),
            Phase::AfterBody => self.after_body(heap, token),
            Phase::InFrameset => self.in_frameset(heap, token),
            Phase::AfterFrameset => self.after_frameset(heap, token),
            Phase::AfterAfterBody => self.after_after_body(heap, token),
            Phase::AfterAfterFrameset => self.after_after_frameset(heap, token),
        }
    }

    /// Finds where a new node goes: its parent and the sibling after it.
    fn place(&self, over: Option<NodeRef>) -> (NodeRef, Option<NodeRef>) {
        let target = over.unwrap_or_else(|| self.current());
        let mut parent = target;
        let mut before = None;
        if self.foster && TABLE_PARTS.contains(&html_name(target)) {
            let last = self.stack.iter().rposition(|node| {
                let local = html_name(*node);
                local == name::template || local == name::table
            });
            match last {
                None => return (self.stack[0], None),
                Some(at) => {
                    let node = self.stack[at];
                    if node.is_html(name::template) {
                        parent = node;
                    } else if let Some((above, _)) =
                        self.shades.get(&node).and_then(|shade| shade.place)
                    {
                        parent = above;
                        before = Some(node);
                    } else if let Some(above) = node.parent() {
                        parent = above;
                        before = Some(node);
                    } else {
                        parent = self.stack[at.saturating_sub(1)];
                    }
                }
            }
        }
        if parent.is_html(name::template) {
            if let Some(patch) = self.patch_of(parent) {
                let end = patch.end.filter(|end| end.parent() == Some(patch.target));
                return (patch.target, end);
            }
            if let Some(contents) = parent.as_element().and_then(|element| element.inner.get()) {
                return (contents, None);
            }
        }
        (parent, before)
    }

    /// Returns what happens to an element.
    fn action(&self, local: Atom, namespace: Namespace) -> Action {
        let action = match &self.filter {
            Some(filter) => filter.action(Name { local, namespace }),
            None => return Action::Keep,
        };
        let is_template = local == name::template && namespace == Namespace::Html;
        match action {
            Action::Unwrap if is_template => Action::Remove,
            action => action,
        }
    }

    /// Takes the attributes out of a tag that its element may not have.
    fn clean(&self, tag: &mut Tag, namespace: Namespace) {
        if let Some(filter) = &self.filter {
            let element = Name {
                local: tag.name,
                namespace,
            };
            tag.attributes.retain(|own| {
                let attribute = Name {
                    local: own.local,
                    namespace: own.namespace,
                };
                filter.allows_attribute(element, attribute, &own.value)
            });
        }
    }

    /// Finds where a node really goes that belongs somewhere, passing elements
    /// that are left out.
    fn resolve(&mut self, (parent, before): Place) -> Place {
        if self.shades.is_empty() {
            return (parent, before);
        }
        let (mut parent, mut before) = (parent, before);
        for _ in 0..=self.shades.len() {
            if let Some(shade) = before.and_then(|before| self.shades.get(&before)) {
                before = shade.place.and_then(|place| place.1);
                continue;
            }
            let Some(shade) = self.shades.get(&parent).filter(|shade| shade.is_open) else {
                break;
            };
            let Some((above, next)) = shade.place else {
                break;
            };
            let is_gone = !self.shades.contains_key(&above)
                && next.is_some_and(|next| {
                    next.parent() != Some(above) && !self.shades.contains_key(&next)
                });
            if is_gone {
                self.is_lost |= self.is_live && parent == self.stack[0];
                return (parent, None);
            }
            before = before.or(next);
            parent = above;
        }
        (
            parent,
            before.filter(|before| before.parent() == Some(parent)),
        )
    }

    /// Reports whether what is in a node is part of the result.
    fn is_shown(&self, node: NodeRef) -> bool {
        if self.shades.is_empty() {
            return true;
        }
        let top = node.ancestors().last().unwrap_or(node);
        !self.shades.contains_key(&top)
    }

    /// Notes that an element that was made is left out.
    fn hide(&mut self, node: NodeRef, action: Action, place: Option<Place>) {
        let shade = Shade {
            is_open: action == Action::Unwrap,
            place,
        };
        self.shades.insert(node, shade);
    }

    /// Moves a node somewhere, or what is inside if it is left out itself.
    fn attach(&mut self, node: NodeRef, place: Place) {
        if let Some(shade) = self.shades.get_mut(&node) {
            shade.place = Some(place);
            if shade.is_open {
                let inside: Vec<NodeRef> = node.children().collect();
                for child in inside {
                    self.attach(child, (node, None));
                }
            }
            return;
        }
        let (parent, before) = self.resolve(place);
        if self.is_lost && parent == self.stack[0] {
            return;
        }
        node.detach();
        let is_full = parent.kind() == Kind::Document && parent.children().any(is_element);
        if !is_full && !node.contains(parent) {
            parent.insert(node, before);
        }
    }

    /// Reports whether the owner wants to know about new nodes.
    fn is_noting(&self) -> bool {
        self.options.scripting || self.is_live
    }

    /// Notes a node that was added to `parent`, if that is part of the result
    /// and the owner wants to know.
    fn note_in(&mut self, parent: NodeRef, node: NodeRef) {
        if self.is_noting() && self.is_shown(parent) {
            self.added.push(node);
        }
    }

    /// Adds text at the current place.
    fn insert_text(&mut self, heap: &Heap, text: &str) {
        let place = self.place(None);
        let (parent, before) = self.resolve(place);
        if parent.kind() == Kind::Document || text.is_empty() {
            return;
        }
        let neighbour = match before {
            Some(before) => before.previous(),
            None => parent.last(),
        };
        if let Some(node) = neighbour
            && node.kind() == Kind::Text
            && let Some(old) = node.as_character()
        {
            let recent = self.added.iter().rev().take(RECENT);
            if self.is_live && !recent.copied().any(|known| known == node) {
                let before = || old.data().to_string();
                self.grown.entry(node).or_insert_with(before);
            }
            old.push(text);
            heap.add_external(text.len());
            return;
        }
        let node = Node::text(heap, parent.owner(), text);
        parent.insert(node, before);
        self.note_in(parent, node);
    }

    /// Adds a comment to `parent`, or at the current place.
    fn insert_comment(&mut self, heap: &Heap, text: &str, parent: Option<NodeRef>) {
        let filter = self.filter.as_ref();
        if filter.is_some_and(|filter| !filter.allows_comments()) {
            return;
        }
        let place = parent.map_or_else(|| self.place(None), |parent| (parent, None));
        let (parent, before) = self.resolve(place);
        let node = Node::comment(heap, parent.owner(), text);
        parent.insert(node, before);
        self.note_in(parent, node);
    }

    /// Adds a comment or instruction. Returns any other token.
    fn insert_note<'a>(
        &mut self,
        heap: &Heap,
        token: Token<'a>,
        parent: Option<NodeRef>,
    ) -> Again<'a> {
        match token {
            Token::Comment(text) => self.insert_comment(heap, &text, parent),
            Token::Instruction(target, data) => {
                let target = Atom::new(target);
                let filter = self.filter.as_ref();
                if filter.is_some_and(|filter| !filter.allows_instruction(target)) {
                    return None;
                }
                let place = parent.map_or_else(|| self.place(None), |parent| (parent, None));
                let (parent, before) = self.resolve(place);
                let node = Node::instruction(heap, parent.owner(), target, data);
                parent.insert(node, before);
                self.note_in(parent, node);
            }
            other => return Some(other),
        }
        None
    }

    /// Creates the element a tag asks for in the document of `near`.
    fn create(&self, heap: &Heap, mut tag: Tag, namespace: Namespace, near: NodeRef) -> NodeRef {
        self.clean(&mut tag, namespace);
        let node = Node::element(heap, near.owner(), namespace, Atom::EMPTY, tag.name);
        if !tag.attributes.is_empty() {
            node.as_element()
                .expect("just made")
                .init_attributes(tag.attributes);
        }
        node
    }

    /// Creates an element again that a tag asked for, which goes nowhere yet.
    fn create_again(&mut self, heap: &Heap, tag: Tag, near: NodeRef) -> NodeRef {
        let action = self.action(tag.name, Namespace::Html);
        let (near, _) = self.resolve((near, None));
        let node = self.create(heap, tag, Namespace::Html, near);
        if action != Action::Keep {
            self.hide(node, action, None);
        }
        node
    }

    /// Adds the element a tag asks for and opens it.
    fn insert_foreign(&mut self, heap: &Heap, tag: Tag, namespace: Namespace) -> NodeRef {
        let place = self.place(None);
        let action = self.action(tag.name, namespace);
        let (parent, before) = self.resolve(place);
        let node = self.create(heap, tag, namespace, parent);
        if action != Action::Keep {
            self.hide(node, action, Some(place));
        } else if parent.kind() != Kind::Document || !parent.children().any(is_element) {
            parent.insert(node, before);
            self.note_in(parent, node);
            self.note_owner(node);
        }
        self.stack.push(node);
        node
    }

    /// Notes that a new control belongs to the open form if it is outside of it
    /// but in the same tree.
    fn note_owner(&mut self, node: NodeRef) {
        let Some(form) = self
            .form
            .filter(|_| self.is_noting() && !self.in_open_template())
        else {
            return;
        };
        let is_control = [
            name::button,
            name::fieldset,
            name::input,
            name::object,
            name::output,
            name::select,
            name::textarea,
        ]
        .iter()
        .any(|local| node.is_html(*local));
        let is_told = is_control
            && node
                .as_element()
                .is_some_and(|element| element.has_attribute(name::form));
        if is_told || !is_control && !node.is_html(name::img) {
            return;
        }
        let top = |node: NodeRef| node.ancestors().last();
        if !node.ancestors().any(|outer| outer == form) && top(node) == top(form) {
            self.owned.push((node, form));
        }
    }

    /// Adds an HTML element and opens it.
    fn insert(&mut self, heap: &Heap, tag: Tag) -> NodeRef {
        self.insert_foreign(heap, tag, Namespace::Html)
    }

    /// Adds an HTML element that has no content.
    fn insert_void(&mut self, heap: &Heap, tag: Tag) {
        self.insert(heap, tag);
        self.stack.pop();
    }

    /// Adds an element whose content is only text.
    fn insert_raw(&mut self, heap: &Heap, tag: Tag, state: State) {
        self.insert(heap, tag);
        self.switch = Some(state);
        self.original = self.phase;
        self.phase = Phase::Text;
    }

    /// Reports whether an element accepted by `wanted` is open in a scope.
    fn in_scope_by(&self, scope: Scope, wanted: impl Fn(NodeRef) -> bool) -> bool {
        for node in self.stack.iter().rev() {
            if wanted(*node) {
                return true;
            }
            let local = html_name(*node);
            let ends = match scope {
                Scope::Table => [name::html, name::table, name::template].contains(&local),
                Scope::ListItem => bounds_scope(*node) || local == name::ol || local == name::ul,
                Scope::Button => bounds_scope(*node) || local == name::button,
                Scope::Default => bounds_scope(*node),
            };
            if ends {
                return false;
            }
        }
        false
    }

    /// Reports whether an HTML element with this name is open in a scope.
    fn in_scope(&self, scope: Scope, local: Atom) -> bool {
        self.in_scope_by(scope, |node| node.is_html(local))
    }

    /// Closes elements until one with one of these names was closed.
    fn pop_until(&mut self, locals: &[Atom]) {
        while let Some(node) = self.stack.pop() {
            if locals.contains(&html_name(node)) {
                break;
            }
        }
    }

    /// Closes elements until the current one has one of these names.
    fn clear_to(&mut self, locals: &[Atom]) {
        while !locals.contains(&self.current_name()) && self.stack.len() > 1 {
            self.stack.pop();
        }
    }

    /// Closes elements whose end tag may be left out, except `but`.
    fn close_implied(&mut self, but: Atom) {
        loop {
            let local = self.current_name();
            if local == but || !IMPLIED.contains(&local) {
                return;
            }
            self.stack.pop();
        }
    }

    /// Closes the open paragraph, if there is one in scope.
    fn close_paragraph(&mut self) {
        if self.in_scope(Scope::Button, name::p) {
            self.close_implied(name::p);
            self.pop_until(&[name::p]);
        }
    }

    /// Reports whether what is parsed ends up in the contents of a template.
    fn in_template_contents(&self) -> bool {
        self.in_open_template()
            || self
                .context
                .is_some_and(|node| node.is_html(name::template))
    }

    /// Reports whether a template is open.
    fn in_open_template(&self) -> bool {
        self.stack.iter().any(|node| node.is_html(name::template))
    }

    /// Forgets formatting elements back to the last marker.
    fn clear_formatting(&mut self) {
        while let Some(Some(_)) = self.formatting.pop() {}
    }

    /// Remembers a formatting element, at most three equal ones.
    fn push_formatting(&mut self, node: NodeRef, tag: Tag) {
        let mut equal = 0;
        let mut earliest = 0;
        for (at, entry) in self.formatting.iter().enumerate().rev() {
            let Some(entry) = entry else { break };
            let same = entry.tag.name == tag.name
                && entry.tag.attributes.len() == tag.attributes.len()
                && entry
                    .tag
                    .attributes
                    .iter()
                    .all(|item| tag.attributes.contains(item));
            if same {
                equal += 1;
                earliest = at;
            }
        }
        if equal >= 3 {
            self.formatting.remove(earliest);
        }
        self.formatting.push(Some(Format { node, tag }));
    }

    /// Opens formatting elements again that misnested tags closed.
    fn reconstruct(&mut self, heap: &Heap) {
        let open = |entry: &Option<Format>, stack: &[NodeRef]| match entry {
            None => true,
            Some(entry) => stack.contains(&entry.node),
        };
        let start = self
            .formatting
            .iter()
            .rposition(|entry| open(entry, &self.stack))
            .map_or(0, |at| at + 1);
        for at in start..self.formatting.len() {
            let Some(entry) = &self.formatting[at] else {
                continue;
            };
            let tag = entry.tag.clone();
            let node = self.insert(heap, tag);
            if let Some(entry) = &mut self.formatting[at] {
                entry.node = node;
            }
        }
    }

    /// Returns the position of a node among the formatting elements.
    fn format_index(&self, node: NodeRef) -> Option<usize> {
        self.formatting
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|entry| entry.node == node))
    }

    /// Repairs misnested formatting elements for an end tag. Returns whether
    /// the tag still has to be handled like any other end tag.
    fn adopt(&mut self, heap: &Heap, subject: Atom) -> bool {
        let current = self.current();
        if current.is_html(subject) && self.format_index(current).is_none() {
            self.stack.pop();
            return false;
        }
        for _ in 0..8 {
            let found = self
                .formatting
                .iter()
                .enumerate()
                .rev()
                .take_while(|(_, entry)| entry.is_some())
                .find(|(_, entry)| {
                    entry
                        .as_ref()
                        .is_some_and(|entry| entry.tag.name == subject)
                })
                .map(|(at, _)| at);
            let Some(format_at) = found else {
                return true;
            };
            let format = self.formatting[format_at].as_ref().expect("not a marker");
            let (element, tag) = (format.node, format.tag.clone());
            let Some(open_at) = self.stack.iter().position(|node| *node == element) else {
                self.formatting.remove(format_at);
                return false;
            };
            if !self.in_scope_by(Scope::Default, |node| node == element) {
                return false;
            }
            let furthest = (open_at + 1..self.stack.len()).find(|at| is_special(self.stack[*at]));
            let Some(furthest_at) = furthest else {
                self.stack.truncate(open_at);
                self.formatting.remove(format_at);
                return false;
            };
            self.adopt_block(heap, element, tag, open_at, furthest_at);
        }
        false
    }

    /// Moves the block at `furthest_at` out of the formatting element at
    /// `open_at`.
    fn adopt_block(
        &mut self,
        heap: &Heap,
        element: NodeRef,
        tag: Tag,
        open_at: usize,
        furthest_at: usize,
    ) {
        let ancestor = self.stack[open_at - 1];
        let block = self.stack[furthest_at];
        let mut bookmark = self.format_index(element).expect("the element is listed");
        let mut last = block;
        let mut at = furthest_at;
        let mut count = 0;
        loop {
            count += 1;
            at -= 1;
            let node = self.stack[at];
            if node == element {
                break;
            }
            let mut listed = self.format_index(node);
            if count > 3
                && let Some(position) = listed.take()
            {
                self.formatting.remove(position);
                if position < bookmark {
                    bookmark -= 1;
                }
            }
            let Some(position) = listed else {
                self.stack.remove(at);
                continue;
            };
            let entry = self.formatting[position].as_ref().expect("not a marker");
            let tag = entry.tag.clone();
            let copy = self.create_again(heap, tag, ancestor);
            if let Some(entry) = &mut self.formatting[position] {
                entry.node = copy;
            }
            self.stack[at] = copy;
            if last == block {
                bookmark = position + 1;
            }
            self.attach(last, (copy, None));
            last = copy;
        }
        let was_shown = self.is_shown(last);
        let foster = std::mem::replace(&mut self.foster, true);
        let place = self.place(Some(ancestor));
        self.foster = foster;
        self.attach(last, place);
        if !was_shown && self.is_live && self.is_shown(last) {
            self.added.push(last);
            self.added.extend(last.descendants());
        }
        let copy = self.create_again(heap, tag.clone(), block);
        let is_open = |node| self.shades.get(&node).is_some_and(|shade| shade.is_open);
        if !is_open(block) && !is_open(copy) {
            block.move_children(copy);
            for node in &self.stack {
                let place = self.shades.get_mut(node).and_then(|own| own.place.as_mut());
                if let Some((parent, _)) = place.filter(|place| place.0 == block) {
                    *parent = copy;
                }
            }
        }
        self.attach(copy, (block, None));
        let old = self.format_index(element).expect("the element is listed");
        self.formatting.remove(old);
        if old < bookmark {
            bookmark -= 1;
        }
        self.formatting
            .insert(bookmark, Some(Format { node: copy, tag }));
        self.stack.retain(|node| *node != element);
        let below = self.stack.iter().position(|node| *node == block);
        let below = below.map_or(self.stack.len(), |at| at + 1);
        self.stack.insert(below, copy);
    }

    /// Chooses the insertion mode from the open elements.
    fn reset_phase(&mut self) {
        for at in (0..self.stack.len()).rev() {
            let last = at == 0;
            let node = match self.context {
                Some(context) if last => context,
                _ => self.stack[at],
            };
            let local = html_name(node);
            let phase = if (local == name::td || local == name::th) && !last {
                Phase::InCell
            } else if local == name::tr {
                Phase::InRow
            } else if [name::tbody, name::thead, name::tfoot].contains(&local) {
                Phase::InTableBody
            } else if local == name::caption {
                Phase::InCaption
            } else if local == name::colgroup {
                Phase::InColumnGroup
            } else if local == name::table {
                Phase::InTable
            } else if local == name::template {
                *self.templates.last().unwrap_or(&Phase::InBody)
            } else if local == name::head && !last {
                Phase::InHead
            } else if local == name::frameset {
                Phase::InFrameset
            } else if local == name::html {
                if self.head.is_none() {
                    Phase::BeforeHead
                } else {
                    Phase::AfterHead
                }
            } else if local == name::body || last {
                Phase::InBody
            } else {
                continue;
            };
            self.phase = phase;
            return;
        }
    }

    /// Before the doctype.
    fn initial<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let token = match token {
            Token::Text(text) => {
                let (_, rest) = split_space(text);
                if rest.is_empty() {
                    return None;
                }
                Token::Text(rest)
            }
            Token::Doctype(doctype) => {
                let quirks = if self.options.srcdoc {
                    Quirks::No
                } else {
                    quirks_of(&doctype)
                };
                self.set_quirks(quirks);
                let node = Node::doctype(
                    heap,
                    self.document,
                    Atom::new(&doctype.name.unwrap_or_default()),
                    doctype.public.unwrap_or_default(),
                    doctype.system.unwrap_or_default(),
                );
                self.document.append(node);
                self.phase = Phase::BeforeHtml;
                return None;
            }
            other => self.insert_note(heap, other, Some(self.document))?,
        };
        if !self.options.srcdoc {
            self.set_quirks(Quirks::Yes);
        }
        self.phase = Phase::BeforeHtml;
        Some(token)
    }

    /// Records the layout mode of the document.
    fn set_quirks(&self, quirks: Quirks) {
        if let Some(document) = self.document.as_document() {
            document.quirks.set(quirks);
        }
    }

    /// Before the `html` element.
    fn before_html<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let mut tag = Tag::new(name::html);
        let mut again = None;
        match token {
            Token::Doctype(_) => return None,
            Token::Text(text) => {
                let (_, rest) = split_space(text);
                if rest.is_empty() {
                    return None;
                }
                again = Some(Token::Text(rest));
            }
            Token::Start(start) if start.name == name::html => tag = start,
            Token::End(end) if !closes_early(end.name) => return None,
            other => again = Some(self.insert_note(heap, other, Some(self.document))?),
        }
        let action = self.action(tag.name, Namespace::Html);
        let node = self.create(heap, tag, Namespace::Html, self.document);
        if action == Action::Keep {
            self.document.append(node);
            if self.is_noting() {
                self.added.push(node);
            }
        } else {
            self.hide(node, action, Some((self.document, None)));
        }
        self.stack.push(node);
        self.phase = Phase::BeforeHead;
        again
    }

    /// Before the `head` element.
    fn before_head<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let mut tag = Tag::new(name::head);
        let mut again = None;
        match token {
            Token::Doctype(_) => return None,
            Token::Text(text) => {
                let (_, rest) = split_space(text);
                if rest.is_empty() {
                    return None;
                }
                again = Some(Token::Text(rest));
            }
            Token::Start(start) if start.name == name::html => {
                return self.in_body(heap, Token::Start(start));
            }
            Token::Start(start) if start.name == name::head => tag = start,
            Token::End(end) if !closes_early(end.name) => return None,
            other => again = Some(self.insert_note(heap, other, None)?),
        }
        self.head = Some(self.insert(heap, tag));
        self.phase = Phase::InHead;
        again
    }

    /// Inside `head`.
    fn in_head<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let token = match token {
            Token::Text(text) => {
                let (space, rest) = split_space(text);
                self.insert_text(heap, space);
                if rest.is_empty() {
                    return None;
                }
                Token::Text(rest)
            }
            Token::Doctype(_) => return None,
            Token::Start(tag) => Token::Start(self.head_start(heap, tag)?),
            Token::End(tag) => {
                if tag.name == name::head {
                    self.stack.pop();
                    self.phase = Phase::AfterHead;
                    return None;
                }
                if tag.name == name::template {
                    self.end_template();
                    return None;
                }
                if ![name::body, name::html, name::br].contains(&tag.name) {
                    return None;
                }
                Token::End(tag)
            }
            other => self.insert_note(heap, other, None)?,
        };
        self.stack.pop();
        self.phase = Phase::AfterHead;
        Some(token)
    }

    /// Handles start tags with rules for `head`. Returns the others.
    fn head_start(&mut self, heap: &Heap, tag: Tag) -> Option<Tag> {
        let local = tag.name;
        if local == name::html {
            self.in_body(heap, Token::Start(tag));
        } else if [
            name::base,
            name::basefont,
            name::bgsound,
            name::link,
            name::meta,
        ]
        .contains(&local)
        {
            self.insert_void(heap, tag);
        } else if local == name::title {
            self.insert_raw(heap, tag, State::Rcdata);
        } else if local == name::noframes
            || local == name::style
            || (local == name::noscript && self.options.scripting)
        {
            self.insert_raw(heap, tag, State::Rawtext);
        } else if local == name::noscript {
            self.insert(heap, tag);
            self.phase = Phase::InHeadNoscript;
        } else if local == name::script {
            self.insert_raw(heap, tag, State::Script);
        } else if local == name::template {
            self.start_template(heap, tag);
        } else if local != name::head {
            return Some(tag);
        }
        None
    }

    /// Opens a template whose content goes where a marker in the document
    /// says, if it names one that is there. Reports whether it does.
    fn start_patch(&mut self, heap: &Heap, tag: &Tag) -> bool {
        let Some(name) = tag.attribute(name::for_).filter(|name| !name.is_empty()) else {
            return false;
        };
        let place = self.place(None);
        let (mut scope, before) = self.resolve(place);
        if before.is_some_and(|before| before.parent() != Some(scope)) {
            return false;
        }
        if self.context.is_none()
            && scope.is_html(name::body)
            && self.stack.contains(&scope)
            && let Some(parent) = scope.parent().filter(|parent| is_element(*parent))
        {
            scope = parent;
        }
        let Some((start, end)) = marker::find(scope, name) else {
            return false;
        };
        let target = start.parent().expect("it is below the scope");
        let around = match self.context {
            Some(context) if target == self.stack[0] => context,
            _ => target.as_shadow().map_or(target, |shadow| shadow.host),
        };
        let namespace = match around.as_element().map(|element| element.namespace) {
            Some(Namespace::MathMl) if refuses_patches(around) => return false,
            Some(own @ (Namespace::MathMl | Namespace::Svg)) if !is_html_point(around) => own,
            _ => Namespace::Html,
        };
        if end != Some(start) {
            let rest = std::iter::successors(start.next(), |node| node.next());
            self.removed
                .extend(rest.take_while(|node| Some(*node) != end));
        }
        let template = self.create(heap, tag.clone(), Namespace::Html, target);
        self.stack.push(template);
        self.patches.push(Patch {
            template,
            target,
            start,
            end,
            namespace,
        });
        if namespace != Namespace::Html {
            self.templates.pop();
            self.templates.push(Phase::InBody);
            self.phase = Phase::InBody;
        }
        true
    }

    /// Takes away the markers of the innermost open template, if its content
    /// went to some.
    fn end_patch(&mut self) {
        let last = self.stack.iter().rfind(|node| node.is_html(name::template));
        if let Some(patch) = self.patches.pop_if(|patch| Some(&patch.template) == last) {
            self.removed.push(patch.start);
            let end = patch.end.filter(|end| *end != patch.start);
            self.removed.extend(end);
        }
    }

    /// Opens a template, or the shadow root it declares.
    fn start_template(&mut self, heap: &Heap, mut tag: Tag) {
        self.clean(&mut tag, Namespace::Html);
        let is_kept = self.action(name::template, Namespace::Html) == Action::Keep;
        self.formatting.push(None);
        self.frameset_ok = false;
        self.phase = Phase::InTemplate;
        self.templates.push(Phase::InTemplate);
        let host = self.current();
        let open = match tag.attribute(name::shadowrootmode) {
            Some(mode) if mode.eq_ignore_ascii_case("open") => Some(true),
            Some(mode) if mode.eq_ignore_ascii_case("closed") => Some(false),
            _ => None,
        };
        let Some(open) = open.filter(|_| {
            self.options.shadow_roots
                && self.stack.len() > 1
                && accepts_shadow(host)
                && host.shadow().is_none()
                && is_kept
                && !self.shades.contains_key(&host)
        }) else {
            if !is_kept || !self.start_patch(heap, &tag) {
                self.insert(heap, tag);
            }
            return;
        };
        let options = ShadowOptions {
            open,
            delegates_focus: tag.attribute(name::shadowrootdelegatesfocus).is_some(),
            clonable: tag.attribute(name::shadowrootclonable).is_some(),
            serializable: tag.attribute(name::shadowrootserializable).is_some(),
            manual_slots: tag
                .attribute(Atom::new("shadowrootslotassignment"))
                .is_some_and(|value| value.eq_ignore_ascii_case("manual")),
            declarative: true,
            null_registry: tag
                .attribute(Atom::new("shadowrootcustomelementregistry"))
                .is_some(),
            forgets_null_registry: false,
            is_browsers: false,
        };
        let shadow = Node::attach_shadow(heap, host, options);
        let node = self.create(heap, tag, Namespace::Html, host);
        node.as_element()
            .expect("just made")
            .inner
            .set(Some(shadow));
        self.stack.push(node);
    }

    /// Closes the innermost template.
    fn end_template(&mut self) {
        if !self.in_open_template() {
            return;
        }
        self.close_thoroughly();
        self.end_patch();
        self.pop_until(&[name::template]);
        self.clear_formatting();
        self.templates.pop();
        self.reset_phase();
    }

    /// Closes everything whose end tag may be left out, also in tables.
    fn close_thoroughly(&mut self) {
        let parts = [
            name::caption,
            name::colgroup,
            name::tbody,
            name::td,
            name::tfoot,
            name::th,
            name::thead,
            name::tr,
        ];
        loop {
            let local = self.current_name();
            if !IMPLIED.contains(&local) && !parts.contains(&local) {
                return;
            }
            self.stack.pop();
        }
    }

    /// Inside `noscript` in `head`, when scripts do not run.
    fn in_head_noscript<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match &token {
            Token::Doctype(_) => return None,
            Token::Comment(_) | Token::Instruction(..) => return self.in_head(heap, token),
            Token::Text(text) => {
                let (space, rest) = split_space(text);
                if !space.is_empty() {
                    self.insert_text(heap, space);
                    return (!rest.is_empty()).then_some(Token::Text(rest));
                }
            }
            Token::Start(tag) => {
                let local = tag.name;
                if [
                    name::html,
                    name::basefont,
                    name::bgsound,
                    name::link,
                    name::meta,
                    name::noframes,
                    name::style,
                ]
                .contains(&local)
                {
                    return self.in_head(heap, token);
                }
                if local == name::head || local == name::noscript {
                    return None;
                }
            }
            Token::End(tag) if tag.name == name::noscript => {
                self.stack.pop();
                self.phase = Phase::InHead;
                return None;
            }
            Token::End(tag) if tag.name != name::br => return None,
            _ => {}
        }
        self.stack.pop();
        self.phase = Phase::InHead;
        Some(token)
    }

    /// Between `head` and `body`.
    fn after_head<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let token = match token {
            Token::Text(text) => {
                let (space, rest) = split_space(text);
                self.insert_text(heap, space);
                if rest.is_empty() {
                    return None;
                }
                Token::Text(rest)
            }
            Token::Doctype(_) => return None,
            Token::Start(tag) => {
                let local = tag.name;
                if local == name::html {
                    return self.in_body(heap, Token::Start(tag));
                }
                if local == name::body {
                    self.insert(heap, tag);
                    self.frameset_ok = false;
                    self.phase = Phase::InBody;
                    return None;
                }
                if local == name::frameset {
                    self.insert(heap, tag);
                    self.phase = Phase::InFrameset;
                    return None;
                }
                if local == name::head {
                    return None;
                }
                if [
                    name::base,
                    name::basefont,
                    name::bgsound,
                    name::link,
                    name::meta,
                    name::noframes,
                    name::script,
                    name::style,
                    name::template,
                    name::title,
                ]
                .contains(&local)
                {
                    let head = self.head.expect("the head was closed");
                    self.stack.push(head);
                    self.head_start(heap, tag);
                    self.stack.retain(|node| *node != head);
                    return None;
                }
                Token::Start(tag)
            }
            Token::End(tag) => {
                if tag.name == name::template {
                    self.end_template();
                    return None;
                }
                if ![name::body, name::html, name::br].contains(&tag.name) {
                    return None;
                }
                Token::End(tag)
            }
            other => self.insert_note(heap, other, None)?,
        };
        self.insert(heap, Tag::new(name::body));
        self.frameset_ok = true;
        self.phase = Phase::InBody;
        Some(token)
    }

    /// Inside `body`.
    fn in_body<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Null | Token::Doctype(_) => None,
            Token::Text(text) => {
                self.reconstruct(heap);
                self.insert_text(heap, text);
                if self.frameset_ok && !text.chars().all(is_space) {
                    self.frameset_ok = false;
                }
                None
            }
            Token::Start(tag) => self.body_start(heap, tag),
            Token::End(tag) => self.body_end(heap, tag),
            Token::End0fInput => {
                if self.templates.is_empty() {
                    self.done = true;
                    None
                } else {
                    self.in_template(heap, Token::End0fInput)
                }
            }
            other => self.insert_note(heap, other, None),
        }
    }

    /// Adds the attributes of `tag` that an element lacks and may have.
    fn merge_attributes(&self, node: NodeRef, mut tag: Tag) {
        self.clean(&mut tag, Namespace::Html);
        let Some(element) = node.as_element() else {
            return;
        };
        for attribute in tag.attributes {
            if !element.has_attribute(attribute.local) {
                element.put_attribute(attribute);
            }
        }
    }

    /// Handles a start tag inside `body`.
    fn body_start<'a>(&mut self, heap: &Heap, mut tag: Tag) -> Again<'a> {
        let local = tag.name;
        match local {
            name::html => {
                if !self.in_open_template() {
                    self.merge_attributes(self.stack[0], tag);
                }
            }
            name::base
            | name::basefont
            | name::bgsound
            | name::link
            | name::meta
            | name::noframes
            | name::script
            | name::style
            | name::template
            | name::title => {
                self.head_start(heap, tag);
            }
            name::body => {
                let body = self.stack.get(1).copied();
                if let Some(body) = body.filter(|node| node.is_html(name::body))
                    && !self.in_open_template()
                {
                    self.frameset_ok = false;
                    self.merge_attributes(body, tag);
                }
            }
            name::frameset => {
                let body = self.stack.get(1).copied();
                if let Some(body) = body.filter(|node| node.is_html(name::body))
                    && self.frameset_ok
                {
                    body.detach();
                    self.stack.truncate(1);
                    self.insert(heap, tag);
                    self.phase = Phase::InFrameset;
                }
            }
            name::address
            | name::article
            | name::aside
            | name::blockquote
            | name::center
            | name::details
            | name::dialog
            | name::dir
            | name::div
            | name::dl
            | name::fieldset
            | name::figcaption
            | name::figure
            | name::footer
            | name::header
            | name::hgroup
            | name::main
            | name::menu
            | name::nav
            | name::ol
            | name::p
            | name::search
            | name::section
            | name::summary
            | name::ul => {
                self.close_paragraph();
                self.insert(heap, tag);
            }
            name::h1 | name::h2 | name::h3 | name::h4 | name::h5 | name::h6 => {
                self.close_paragraph();
                if HEADINGS.contains(&self.current_name()) {
                    self.stack.pop();
                }
                self.insert(heap, tag);
            }
            name::pre | name::listing => {
                self.close_paragraph();
                self.insert(heap, tag);
                self.skip_newline = true;
                self.frameset_ok = false;
            }
            name::form => {
                let template = self.in_template_contents();
                if self.form.is_some() && !template {
                    return None;
                }
                self.close_paragraph();
                let node = self.insert(heap, tag);
                if !template {
                    self.form = Some(node);
                }
            }
            name::li => self.start_item(heap, tag, &[name::li]),
            name::dd | name::dt => self.start_item(heap, tag, &[name::dd, name::dt]),
            name::plaintext => {
                self.close_paragraph();
                self.insert(heap, tag);
                self.switch = Some(State::Plaintext);
            }
            name::button => {
                if self.in_scope(Scope::Default, name::button) {
                    self.close_implied(Atom::EMPTY);
                    self.pop_until(&[name::button]);
                }
                self.reconstruct(heap);
                self.insert(heap, tag);
                self.frameset_ok = false;
            }
            name::a => {
                let found = self
                    .formatting
                    .iter()
                    .rev()
                    .map_while(Option::as_ref)
                    .find(|entry| entry.tag.name == name::a)
                    .map(|entry| entry.node);
                if let Some(old) = found {
                    self.adopt(heap, name::a);
                    if let Some(at) = self.format_index(old) {
                        self.formatting.remove(at);
                    }
                    self.stack.retain(|node| *node != old);
                }
                self.start_format(heap, tag);
            }
            name::b
            | name::big
            | name::code
            | name::em
            | name::font
            | name::i
            | name::s
            | name::small
            | name::strike
            | name::strong
            | name::tt
            | name::u => self.start_format(heap, tag),
            name::nobr => {
                self.reconstruct(heap);
                if self.in_scope(Scope::Default, name::nobr) {
                    if self.adopt(heap, name::nobr) {
                        self.end_any(name::nobr);
                    }
                    self.reconstruct(heap);
                }
                self.start_format(heap, tag);
            }
            name::applet | name::marquee | name::object => {
                self.reconstruct(heap);
                self.insert(heap, tag);
                self.formatting.push(None);
                self.frameset_ok = false;
            }
            name::table => {
                let quirks = self
                    .document
                    .as_document()
                    .map(|document| document.quirks.get());
                if quirks != Some(Quirks::Yes) {
                    self.close_paragraph();
                }
                self.insert(heap, tag);
                self.frameset_ok = false;
                self.phase = Phase::InTable;
            }
            name::area | name::br | name::embed | name::img | name::keygen | name::wbr => {
                self.reconstruct(heap);
                self.insert_void(heap, tag);
                self.frameset_ok = false;
            }
            name::input => {
                if self.context.is_some_and(|node| node.is_html(name::select)) {
                    return None;
                }
                if self.in_scope(Scope::Default, name::select) {
                    self.pop_until(&[name::select]);
                }
                self.reconstruct(heap);
                self.frameset_ok &= is_hidden_input(&tag);
                self.insert_void(heap, tag);
            }
            name::param | name::source | name::track => self.insert_void(heap, tag),
            name::hr => {
                self.close_paragraph();
                if self.in_scope(Scope::Default, name::select) {
                    self.close_implied(Atom::EMPTY);
                }
                self.insert_void(heap, tag);
                self.frameset_ok = false;
            }
            name::image => {
                tag.name = name::img;
                return Some(Token::Start(tag));
            }
            name::textarea => {
                self.insert_raw(heap, tag, State::Rcdata);
                self.skip_newline = true;
                self.frameset_ok = false;
            }
            name::xmp => {
                self.close_paragraph();
                self.reconstruct(heap);
                self.frameset_ok = false;
                self.insert_raw(heap, tag, State::Rawtext);
            }
            name::iframe => {
                self.frameset_ok = false;
                self.insert_raw(heap, tag, State::Rawtext);
            }
            name::noembed => self.insert_raw(heap, tag, State::Rawtext),
            name::noscript if self.options.scripting => {
                self.insert_raw(heap, tag, State::Rawtext);
            }
            name::select => {
                if self.context.is_some_and(|node| node.is_html(name::select)) {
                    return None;
                }
                if self.in_scope(Scope::Default, name::select) {
                    self.pop_until(&[name::select]);
                    return None;
                }
                self.reconstruct(heap);
                self.insert(heap, tag);
                self.frameset_ok = false;
            }
            name::option | name::optgroup => {
                if self.in_scope(Scope::Default, name::select) {
                    let keep = if local == name::option {
                        name::optgroup
                    } else {
                        Atom::EMPTY
                    };
                    self.close_implied(keep);
                } else if self.current_name() == name::option {
                    self.stack.pop();
                }
                self.reconstruct(heap);
                self.insert(heap, tag);
            }
            name::rb | name::rtc | name::rp | name::rt => {
                if self.in_scope(Scope::Default, name::ruby) {
                    let nested = local == name::rp || local == name::rt;
                    self.close_implied(if nested { name::rtc } else { Atom::EMPTY });
                }
                self.insert(heap, tag);
            }
            name::math | name::svg => {
                self.reconstruct(heap);
                let namespace = if local == name::svg {
                    Namespace::Svg
                } else {
                    Namespace::MathMl
                };
                foreign::adjust_attributes(&mut tag, namespace);
                let closed = tag.self_closing;
                self.insert_foreign(heap, tag, namespace);
                if closed {
                    self.stack.pop();
                }
            }
            name::caption
            | name::col
            | name::colgroup
            | name::frame
            | name::head
            | name::tbody
            | name::td
            | name::tfoot
            | name::th
            | name::thead
            | name::tr => {}
            _ => {
                self.reconstruct(heap);
                self.insert(heap, tag);
            }
        }
        None
    }

    /// Opens a list item after closing the one before it.
    fn start_item(&mut self, heap: &Heap, tag: Tag, siblings: &[Atom]) {
        self.frameset_ok = false;
        for at in (0..self.stack.len()).rev() {
            let node = self.stack[at];
            let local = html_name(node);
            if siblings.contains(&local) {
                self.close_implied(local);
                self.pop_until(&[local]);
                break;
            }
            if is_special(node) && ![name::address, name::div, name::p].contains(&local) {
                break;
            }
        }
        self.close_paragraph();
        self.insert(heap, tag);
    }

    /// Opens a formatting element.
    fn start_format(&mut self, heap: &Heap, tag: Tag) {
        self.reconstruct(heap);
        let node = self.insert(heap, tag.clone());
        self.push_formatting(node, tag);
    }

    /// Closes the element with this name if it is in the default scope.
    /// Returns whether it was.
    fn end_scoped(&mut self, local: Atom) -> bool {
        let open = self.in_scope(Scope::Default, local);
        if open {
            self.close_implied(Atom::EMPTY);
            self.pop_until(&[local]);
        }
        open
    }

    /// Handles an end tag inside `body`.
    fn body_end<'a>(&mut self, heap: &Heap, tag: Tag) -> Again<'a> {
        let local = tag.name;
        match local {
            name::template => self.end_template(),
            name::body | name::html => {
                if self.in_scope(Scope::Default, name::body) {
                    self.phase = Phase::AfterBody;
                    if local == name::html {
                        return Some(Token::End(tag));
                    }
                }
            }
            name::address
            | name::article
            | name::aside
            | name::blockquote
            | name::button
            | name::center
            | name::details
            | name::dialog
            | name::dir
            | name::div
            | name::dl
            | name::fieldset
            | name::figcaption
            | name::figure
            | name::footer
            | name::header
            | name::hgroup
            | name::listing
            | name::main
            | name::menu
            | name::nav
            | name::ol
            | name::pre
            | name::search
            | name::section
            | name::select
            | name::summary
            | name::ul => {
                self.end_scoped(local);
            }
            name::form => self.end_form(),
            name::p => {
                if !self.in_scope(Scope::Button, name::p) {
                    self.insert(heap, Tag::new(name::p));
                }
                self.close_paragraph();
            }
            name::li => {
                if self.in_scope(Scope::ListItem, name::li) {
                    self.close_implied(name::li);
                    self.pop_until(&[name::li]);
                }
            }
            name::dd | name::dt => {
                if self.in_scope(Scope::Default, local) {
                    self.close_implied(local);
                    self.pop_until(&[local]);
                }
            }
            name::h1 | name::h2 | name::h3 | name::h4 | name::h5 | name::h6 => {
                if self.in_scope_by(Scope::Default, |node| HEADINGS.contains(&html_name(node))) {
                    self.close_implied(Atom::EMPTY);
                    self.pop_until(&HEADINGS);
                }
            }
            name::a
            | name::b
            | name::big
            | name::code
            | name::em
            | name::font
            | name::i
            | name::nobr
            | name::s
            | name::small
            | name::strike
            | name::strong
            | name::tt
            | name::u => {
                if self.adopt(heap, local) {
                    self.end_any(local);
                }
            }
            name::applet | name::marquee | name::object => {
                if self.end_scoped(local) {
                    self.clear_formatting();
                }
            }
            name::br => {
                self.reconstruct(heap);
                self.insert_void(heap, Tag::new(name::br));
                self.frameset_ok = false;
            }
            _ => self.end_any(local),
        }
        None
    }

    /// Closes the open form.
    fn end_form(&mut self) {
        if self.in_template_contents() {
            self.end_scoped(name::form);
            return;
        }
        if let Some(form) = self.form.take()
            && self.in_scope_by(Scope::Default, |node| node == form)
        {
            self.close_implied(Atom::EMPTY);
            self.stack.retain(|node| *node != form);
        }
    }

    /// Closes the nearest element with this name unless a special one is
    /// nearer.
    fn end_any(&mut self, local: Atom) {
        for at in (0..self.stack.len()).rev() {
            let node = self.stack[at];
            if node.is_html(local) {
                self.close_implied(local);
                self.stack.truncate(at);
                return;
            }
            if is_special(node) {
                return;
            }
        }
    }

    /// Inside an element that holds only text.
    fn text<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Text(text) => self.insert_text(heap, text),
            Token::Null => self.insert_text(heap, "\u{fffd}"),
            Token::End0fInput => {
                let node = self.stack.pop();
                self.unfinished = node.filter(|node| node.is_html(name::script));
                self.phase = self.original;
                return Some(token);
            }
            _ => {
                let node = self.stack.pop();
                self.phase = self.original;
                self.script = node.filter(|node| node.is_html(name::script));
            }
        }
        None
    }

    /// Inside `table`.
    fn in_table<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let context = [name::table, name::template, name::html];
        match token {
            Token::Text(_) | Token::Null
                if TABLE_PARTS.contains(&self.current_name())
                    || self.current_name() == name::template =>
            {
                self.table_text.clear();
                self.original = self.phase;
                self.phase = Phase::InTableText;
                Some(token)
            }
            Token::Comment(_) | Token::Instruction(..) => self.insert_note(heap, token, None),
            Token::Doctype(_) => None,
            Token::End0fInput => self.in_body(heap, token),
            Token::Start(tag) => match tag.name {
                name::caption => {
                    self.clear_to(&context);
                    self.formatting.push(None);
                    self.insert(heap, tag);
                    self.phase = Phase::InCaption;
                    None
                }
                name::colgroup => {
                    self.clear_to(&context);
                    self.insert(heap, tag);
                    self.phase = Phase::InColumnGroup;
                    None
                }
                name::col => {
                    self.clear_to(&context);
                    self.insert(heap, Tag::new(name::colgroup));
                    self.phase = Phase::InColumnGroup;
                    Some(Token::Start(tag))
                }
                name::tbody | name::tfoot | name::thead => {
                    self.clear_to(&context);
                    self.insert(heap, tag);
                    self.phase = Phase::InTableBody;
                    None
                }
                name::td | name::th | name::tr => {
                    self.clear_to(&context);
                    self.insert(heap, Tag::new(name::tbody));
                    self.phase = Phase::InTableBody;
                    Some(Token::Start(tag))
                }
                name::table => {
                    if !self.in_scope(Scope::Table, name::table) {
                        return None;
                    }
                    self.pop_until(&[name::table]);
                    self.reset_phase();
                    Some(Token::Start(tag))
                }
                name::style | name::script | name::template => {
                    self.head_start(heap, tag);
                    None
                }
                name::input if is_hidden_input(&tag) => {
                    self.insert_void(heap, tag);
                    None
                }
                name::form => {
                    let template = self.in_template_contents();
                    if self.form.is_none() || template {
                        let node = self.insert(heap, tag);
                        if !template {
                            self.form = Some(node);
                        }
                        self.stack.pop();
                    }
                    None
                }
                _ => self.foster(heap, Token::Start(tag)),
            },
            Token::End(tag) => match tag.name {
                name::table => {
                    if self.in_scope(Scope::Table, name::table) {
                        self.pop_until(&[name::table]);
                        self.reset_phase();
                    }
                    None
                }
                name::body
                | name::caption
                | name::col
                | name::colgroup
                | name::html
                | name::tbody
                | name::td
                | name::tfoot
                | name::th
                | name::thead
                | name::tr => None,
                name::template => {
                    self.end_template();
                    None
                }
                _ => self.foster(heap, Token::End(tag)),
            },
            other => self.foster(heap, other),
        }
    }

    /// Handles a token that does not belong in a table.
    fn foster<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        self.foster = true;
        let again = self.in_body(heap, token);
        self.foster = false;
        again
    }

    /// Collects text inside a table.
    fn in_table_text<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Null => return None,
            Token::Text(text) => {
                self.table_text.push_str(text);
                return None;
            }
            _ => {}
        }
        let text = std::mem::take(&mut self.table_text);
        if text.chars().all(is_space) {
            self.insert_text(heap, &text);
        } else {
            self.foster(heap, Token::Text(&text));
        }
        self.phase = self.original;
        Some(token)
    }

    /// Inside `caption`.
    fn in_caption<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let parts = [
            name::caption,
            name::col,
            name::colgroup,
            name::tbody,
            name::td,
            name::tfoot,
            name::th,
            name::thead,
            name::tr,
        ];
        let (closes, again) = match &token {
            Token::End(tag) if tag.name == name::caption => (true, false),
            Token::End(tag) if tag.name == name::table => (true, true),
            Token::Start(tag) if parts.contains(&tag.name) => (true, true),
            Token::End(tag)
                if tag.name == name::body
                    || tag.name == name::html
                    || parts.contains(&tag.name) =>
            {
                return None;
            }
            _ => (false, false),
        };
        if !closes {
            return self.in_body(heap, token);
        }
        if !self.in_scope(Scope::Table, name::caption) {
            return None;
        }
        self.close_implied(Atom::EMPTY);
        self.pop_until(&[name::caption]);
        self.clear_formatting();
        self.phase = Phase::InTable;
        again.then_some(token)
    }

    /// Inside `colgroup`.
    fn in_column_group<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let token = match token {
            Token::Text(text) => {
                let (space, rest) = split_space(text);
                self.insert_text(heap, space);
                if rest.is_empty() {
                    return None;
                }
                Token::Text(rest)
            }
            Token::Doctype(_) => return None,
            Token::Start(tag) if tag.name == name::html => {
                return self.in_body(heap, Token::Start(tag));
            }
            Token::Start(tag) if tag.name == name::col => {
                self.insert_void(heap, tag);
                return None;
            }
            Token::Start(tag) if tag.name == name::template => {
                self.start_template(heap, tag);
                return None;
            }
            Token::End(tag) if tag.name == name::template => {
                self.end_template();
                return None;
            }
            Token::End(tag) if tag.name == name::col => return None,
            Token::End(tag) if tag.name == name::colgroup => {
                if self.current_name() == name::colgroup {
                    self.stack.pop();
                    self.phase = Phase::InTable;
                }
                return None;
            }
            Token::End0fInput => return self.in_body(heap, token),
            other => self.insert_note(heap, other, None)?,
        };
        if self.current_name() != name::colgroup {
            return match token {
                Token::Text(text) => {
                    let end = text.find(is_space).unwrap_or(text.len());
                    (end < text.len()).then(|| Token::Text(&text[end..]))
                }
                _ => None,
            };
        }
        self.stack.pop();
        self.phase = Phase::InTable;
        Some(token)
    }

    /// Inside `tbody`, `thead` or `tfoot`.
    fn in_table_body<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let sections = [name::tbody, name::tfoot, name::thead];
        let context = [
            name::tbody,
            name::tfoot,
            name::thead,
            name::template,
            name::html,
        ];
        let leaves = match &token {
            Token::Start(tag) if tag.name == name::tr => {
                self.clear_to(&context);
                let Token::Start(tag) = token else {
                    return None;
                };
                self.insert(heap, tag);
                self.phase = Phase::InRow;
                return None;
            }
            Token::Start(tag) if tag.name == name::td || tag.name == name::th => {
                self.clear_to(&context);
                self.insert(heap, Tag::new(name::tr));
                self.phase = Phase::InRow;
                return Some(token);
            }
            Token::End(tag) if sections.contains(&tag.name) => {
                if self.in_scope(Scope::Table, tag.name) {
                    self.clear_to(&context);
                    self.stack.pop();
                    self.phase = Phase::InTable;
                }
                return None;
            }
            Token::Start(tag) => {
                sections.contains(&tag.name)
                    || [name::caption, name::col, name::colgroup].contains(&tag.name)
            }
            Token::End(tag) if tag.name == name::table => true,
            Token::End(tag)
                if [
                    name::body,
                    name::caption,
                    name::col,
                    name::colgroup,
                    name::html,
                    name::td,
                    name::th,
                    name::tr,
                ]
                .contains(&tag.name) =>
            {
                return None;
            }
            _ => false,
        };
        if !leaves {
            return self.in_table(heap, token);
        }
        if !self.in_scope_by(Scope::Table, |node| sections.contains(&html_name(node))) {
            return None;
        }
        self.clear_to(&context);
        self.stack.pop();
        self.phase = Phase::InTable;
        Some(token)
    }

    /// Inside `tr`.
    fn in_row<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        let sections = [name::tbody, name::tfoot, name::thead];
        let context = [name::tr, name::template, name::html];
        let again = match token {
            Token::Start(tag) if tag.name == name::td || tag.name == name::th => {
                self.clear_to(&context);
                self.insert(heap, tag);
                self.phase = Phase::InCell;
                self.formatting.push(None);
                return None;
            }
            Token::Start(tag)
                if sections.contains(&tag.name)
                    || [name::caption, name::col, name::colgroup, name::tr].contains(&tag.name) =>
            {
                Some(Token::Start(tag))
            }
            Token::End(tag) if tag.name == name::tr => None,
            Token::End(tag) if tag.name == name::table => Some(Token::End(tag)),
            Token::End(tag) if sections.contains(&tag.name) => {
                if !self.in_scope(Scope::Table, tag.name) {
                    return None;
                }
                Some(Token::End(tag))
            }
            Token::End(tag)
                if [
                    name::body,
                    name::caption,
                    name::col,
                    name::colgroup,
                    name::html,
                    name::td,
                    name::th,
                ]
                .contains(&tag.name) =>
            {
                return None;
            }
            other => return self.in_table(heap, other),
        };
        if !self.in_scope(Scope::Table, name::tr) {
            return None;
        }
        self.clear_to(&context);
        self.stack.pop();
        self.phase = Phase::InTableBody;
        again
    }

    /// Inside `td` or `th`.
    fn in_cell<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match &token {
            Token::End(tag) if tag.name == name::td || tag.name == name::th => {
                if self.in_scope(Scope::Table, tag.name) {
                    self.close_implied(Atom::EMPTY);
                    self.pop_until(&[tag.name]);
                    self.clear_formatting();
                    self.phase = Phase::InRow;
                }
                None
            }
            Token::Start(tag)
                if [
                    name::caption,
                    name::col,
                    name::colgroup,
                    name::tbody,
                    name::td,
                    name::tfoot,
                    name::th,
                    name::thead,
                    name::tr,
                ]
                .contains(&tag.name) =>
            {
                self.close_cell().then_some(token)
            }
            Token::End(tag)
                if [
                    name::body,
                    name::caption,
                    name::col,
                    name::colgroup,
                    name::html,
                ]
                .contains(&tag.name) =>
            {
                None
            }
            Token::End(tag) if TABLE_PARTS.contains(&tag.name) => {
                (self.in_scope(Scope::Table, tag.name) && self.close_cell()).then_some(token)
            }
            _ => self.in_body(heap, token),
        }
    }

    /// Closes the open table cell. Returns whether there was one.
    fn close_cell(&mut self) -> bool {
        let cells = [name::td, name::th];
        if !self.in_scope_by(Scope::Table, |node| cells.contains(&html_name(node))) {
            return false;
        }
        self.close_implied(Atom::EMPTY);
        self.pop_until(&cells);
        self.clear_formatting();
        self.phase = Phase::InRow;
        true
    }

    /// Inside `template`.
    fn in_template<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Start(tag) => {
                let phase = match tag.name {
                    name::base
                    | name::basefont
                    | name::bgsound
                    | name::link
                    | name::meta
                    | name::noframes
                    | name::script
                    | name::style
                    | name::template
                    | name::title => {
                        self.head_start(heap, tag);
                        return None;
                    }
                    name::caption | name::colgroup | name::tbody | name::tfoot | name::thead => {
                        Phase::InTable
                    }
                    name::col => Phase::InColumnGroup,
                    name::tr => Phase::InTableBody,
                    name::td | name::th => Phase::InRow,
                    _ => Phase::InBody,
                };
                self.templates.pop();
                self.templates.push(phase);
                self.phase = phase;
                Some(Token::Start(tag))
            }
            Token::End(tag) => {
                if tag.name == name::template {
                    self.end_template();
                }
                None
            }
            Token::End0fInput => {
                if !self.in_open_template() {
                    self.done = true;
                    return None;
                }
                self.end_patch();
                self.pop_until(&[name::template]);
                self.clear_formatting();
                self.templates.pop();
                self.reset_phase();
                Some(token)
            }
            other => self.in_body(heap, other),
        }
    }

    /// After `</body>`.
    fn after_body<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Text(text) => {
                let (space, rest) = split_space(text);
                if !space.is_empty() {
                    self.in_body(heap, Token::Text(space));
                }
                if rest.is_empty() {
                    return None;
                }
                self.phase = Phase::InBody;
                Some(Token::Text(rest))
            }
            Token::Comment(_) | Token::Instruction(..) => {
                self.insert_note(heap, token, Some(self.stack[0]))
            }
            Token::Doctype(_) => None,
            Token::Start(tag) if tag.name == name::html => self.in_body(heap, Token::Start(tag)),
            Token::End(tag) if tag.name == name::html => {
                if self.context.is_none() {
                    self.phase = Phase::AfterAfterBody;
                }
                None
            }
            Token::End0fInput => {
                self.done = true;
                None
            }
            other => {
                self.phase = Phase::InBody;
                Some(other)
            }
        }
    }

    /// Inserts only the white space of a text.
    fn insert_spaces(&mut self, heap: &Heap, text: &str) {
        let spaces: String = text.chars().filter(|c| is_space(*c)).collect();
        self.insert_text(heap, &spaces);
    }

    /// Inside `frameset`.
    fn in_frameset<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Text(text) => self.insert_spaces(heap, text),
            Token::Comment(_) | Token::Instruction(..) => {
                return self.insert_note(heap, token, None);
            }
            Token::Start(tag) => match tag.name {
                name::html => return self.in_body(heap, Token::Start(tag)),
                name::frameset => {
                    self.insert(heap, tag);
                }
                name::frame => self.insert_void(heap, tag),
                name::noframes => {
                    self.head_start(heap, tag);
                }
                _ => {}
            },
            Token::End(tag) if tag.name == name::frameset => {
                if self.stack.len() > 1 {
                    self.stack.pop();
                    if self.context.is_none() && self.current_name() != name::frameset {
                        self.phase = Phase::AfterFrameset;
                    }
                }
            }
            Token::End0fInput => self.done = true,
            _ => {}
        }
        None
    }

    /// After `</frameset>`.
    fn after_frameset<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Text(text) => self.insert_spaces(heap, text),
            Token::Comment(_) | Token::Instruction(..) => {
                return self.insert_note(heap, token, None);
            }
            Token::Start(tag) if tag.name == name::html => {
                return self.in_body(heap, Token::Start(tag));
            }
            Token::Start(tag) if tag.name == name::noframes => {
                self.head_start(heap, tag);
            }
            Token::End(tag) if tag.name == name::html => self.phase = Phase::AfterAfterFrameset,
            Token::End0fInput => self.done = true,
            _ => {}
        }
        None
    }

    /// After `</html>`.
    fn after_after_body<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Comment(_) | Token::Instruction(..) => {
                self.insert_note(heap, token, Some(self.document))
            }
            Token::Text(text) => {
                let (space, rest) = split_space(text);
                if !space.is_empty() {
                    self.in_body(heap, Token::Text(space));
                }
                if rest.is_empty() {
                    return None;
                }
                self.phase = Phase::InBody;
                Some(Token::Text(rest))
            }
            Token::Doctype(_) => None,
            Token::Start(tag) if tag.name == name::html => self.in_body(heap, Token::Start(tag)),
            Token::End0fInput => {
                self.done = true;
                None
            }
            other => {
                self.phase = Phase::InBody;
                Some(other)
            }
        }
    }

    /// After `</html>` of a page with frames.
    fn after_after_frameset<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Comment(_) | Token::Instruction(..) => {
                return self.insert_note(heap, token, Some(self.document));
            }
            Token::Text(text) => {
                let spaces: String = text.chars().filter(|c| is_space(*c)).collect();
                if !spaces.is_empty() {
                    self.in_body(heap, Token::Text(&spaces));
                }
            }
            Token::Start(tag) if tag.name == name::html => {
                return self.in_body(heap, Token::Start(tag));
            }
            Token::Start(tag) if tag.name == name::noframes => {
                self.head_start(heap, tag);
            }
            Token::End0fInput => self.done = true,
            _ => {}
        }
        None
    }

    /// Inside SVG or MathML.
    fn foreign<'a>(&mut self, heap: &Heap, token: Token<'a>) -> Again<'a> {
        match token {
            Token::Null => self.insert_text(heap, "\u{fffd}"),
            Token::Text(text) => {
                self.insert_text(heap, text);
                if self.frameset_ok && !text.chars().all(is_space) {
                    self.frameset_ok = false;
                }
            }
            Token::Start(mut tag) => {
                if foreign::breaks_out(&tag) {
                    return match self.leave_foreign() {
                        true => self.by_phase(heap, Token::Start(tag)),
                        false => None,
                    };
                }
                let namespace = self
                    .adjusted()
                    .map_or(Namespace::Html, |node| self.content_of(node));
                if namespace == Namespace::Svg {
                    tag.name = foreign::svg_name(tag.name);
                }
                foreign::adjust_attributes(&mut tag, namespace);
                let closed = tag.self_closing;
                let node = self.insert_foreign(heap, tag, namespace);
                if closed {
                    self.stack.pop();
                    self.script = Some(node).filter(|node| is_svg_script(*node));
                }
            }
            Token::End(tag) => return self.end_foreign(heap, tag),
            Token::Comment(_) | Token::Instruction(..) => {
                return self.insert_note(heap, token, None);
            }
            Token::Doctype(_) | Token::End0fInput => {}
        }
        None
    }

    /// Closes foreign elements up to one that holds HTML.
    /// Reports whether that led out of it: templates whose content goes into a
    /// part of foreign content keep it.
    fn leave_foreign(&mut self) -> bool {
        while self.stack.len() > 1 {
            let node = self.current();
            if in_html(node) || is_html_point(node) || is_mathml_text(node) {
                break;
            }
            self.stack.pop();
        }
        let current = self.current();
        self.patch_of(current)
            .is_none_or(|patch| patch.namespace == Namespace::Html)
    }

    /// Handles an end tag inside SVG or MathML.
    fn end_foreign<'a>(&mut self, heap: &Heap, tag: Tag) -> Again<'a> {
        if is_svg_script(self.current()) && tag.name == name::script {
            self.script = self.stack.pop();
            return None;
        }
        if tag.name == name::br || tag.name == name::p {
            return match self.leave_foreign() {
                true => self.by_phase(heap, Token::End(tag)),
                false => None,
            };
        }
        for at in (1..self.stack.len()).rev() {
            let node = self.stack[at];
            if in_html(node) {
                return self.by_phase(heap, Token::End(tag));
            }
            let same = node.as_element().is_some_and(|element| {
                element
                    .local
                    .as_str()
                    .eq_ignore_ascii_case(tag.name.as_str())
            });
            if same {
                self.stack.truncate(at);
                return None;
            }
        }
        None
    }
}

/// Reports whether a node is an element.
fn is_element(node: NodeRef) -> bool {
    node.kind() == Kind::Element
}

/// Reports whether an end tag before `body` opens the missing elements.
fn closes_early(local: Atom) -> bool {
    [name::head, name::body, name::html, name::br].contains(&local)
}

/// Reports whether a node is an SVG `script` element.
fn is_svg_script(node: NodeRef) -> bool {
    node.as_element()
        .is_some_and(|element| element.namespace == Namespace::Svg && element.local == name::script)
}

/// Reports whether an element may have a shadow root.
pub(crate) fn accepts_shadow(node: NodeRef) -> bool {
    let local = html_name(node);
    local.as_str().contains('-')
        || HEADINGS.contains(&local)
        || [
            name::article,
            name::aside,
            name::blockquote,
            name::body,
            name::div,
            name::footer,
            name::header,
            name::main,
            name::nav,
            name::p,
            name::section,
            name::span,
        ]
        .contains(&local)
}
