//! Documents.

use crate::bind::{Class, NEW, both, call};
use crate::collection::{self, Filter};
use crate::element::{is_element_name, split_name};
use crate::event;
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::info::Noted;
use crate::node::root;
use crate::object::data;
use crate::sheets::Looks;
use crate::web::Web;
use dom::{Atom, Attribute, Document, Kind, Mode, Namespace, Node, NodeRef, Quirks, Tree, name};
use encoding::Encoding;
use gc::{Gc, Marker, Trace};
use html::Parser;
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// How far a document is loaded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ready {
    /// It is being parsed.
    Loading,
    /// What it refers to is being loaded.
    Interactive,
    /// All is there.
    Complete,
}

/// What the platform knows about a document.
pub struct DocumentInfo {
    /// The window that shows it.
    pub global: Cell<Option<Obj>>,
    /// The registry of custom elements a program gave it.
    pub registry: Cell<Option<Gc<crate::custom::Registry>>>,
    /// Its address.
    pub url: RefCell<Url>,
    /// The address others are relative to, and the version of the document it
    /// was worked out for.
    base: RefCell<Option<(u64, Url)>>,
    /// The kind of its source.
    pub content_type: RefCell<String>,
    /// The name of its encoding.
    pub encoding: Cell<&'static str>,
    /// Whether it is read and written as XML.
    pub is_xml: Cell<bool>,
    /// Whether a program made it as an `XMLDocument`.
    pub is_made_xml: Cell<bool>,
    /// Whether it asked to be replaced after a while.
    pub is_refreshing: Cell<bool>,
    /// When and by what, while the time does not run yet.
    pub refresh: RefCell<Option<(u32, Url)>>,
    /// How far it is.
    pub ready: Cell<Ready>,
    /// The script that runs.
    pub current_script: Cell<Option<NodeRef>>,
    /// The element with the focus.
    pub focused: Noted<Option<NodeRef>>,
    /// The element that fills the screen.
    pub fullscreen: Noted<Option<NodeRef>>,
    /// The popovers that are shown and close by themselves, the last one on
    /// top, and whether each is among the hints.
    pub popovers: RefCell<Vec<(NodeRef, bool)>>,
    /// Whether something chose what has the focus, so that `autofocus` does not.
    pub is_focus_chosen: Cell<bool>,
    /// The element the address points at.
    pub target: Noted<Option<NodeRef>>,
    /// The parts of its text the address asks to be shown.
    pub directives: RefCell<Vec<crate::directive::TextDirective>>,
    /// What reads its source.
    pub parser: RefCell<Option<Parser>>,
    /// What reads its source if that is XML.
    pub xml: RefCell<Option<crate::xml::Parser>>,
    /// How many scripts of it write into the source right now.
    pub writing: Cell<u32>,
    /// Whether programs opened it to write it anew.
    pub is_open: Cell<bool>,
    /// Whether it stands for one that could not be loaded, which tools show at
    /// an address of its own.
    pub is_broken: Cell<bool>,
    /// Whether the parser waits for a script.
    pub is_blocked: Cell<bool>,
    /// Whether it was told that everything is parsed.
    pub is_loaded: Cell<bool>,
    /// The script the parser waits for.
    pub blocking: RefCell<Option<crate::script::Pending>>,
    /// Scripts that run as soon as they are there.
    pub soon: RefCell<Vec<crate::script::Pending>>,
    /// Scripts that run once everything is parsed.
    pub deferred: RefCell<Vec<crate::script::Pending>>,
    /// Scripts of programs that run in order.
    pub ordered: RefCell<Vec<crate::script::Pending>>,
    /// How many things must be there before it is complete.
    pub blockers: Cell<u32>,
    /// What it looked like, if it is made of shapes.
    pub drawings: RefCell<Vec<crate::picture::Drawing>>,
    /// The address of the page that led here.
    pub referrer: RefCell<String>,
    /// How much others are told about the address.
    pub policy: RefCell<String>,
    /// The content security policies it is under.
    pub csp: RefCell<Vec<Rc<crate::csp::Policy>>>,
    /// Whether those include all it takes from where it came from, so that the
    /// documents around it add none.
    pub has_inherited_csp: Cell<bool>,
    /// When it changed last, as text.
    pub modified: RefCell<String>,
    /// How many scripts must not write.
    pub no_write: Cell<u32>,
    /// How many changes of it are being made in which programs that write into
    /// it fail.
    pub bars_write: Cell<u32>,
    /// Whether markup in it may declare shadow roots although it is in no
    /// window.
    pub takes_shadows: Cell<bool>,
    /// Whether `document.designMode` is on.
    pub is_editable: Cell<bool>,
    /// Tells it from others in the history.
    pub number: Cell<u32>,
    /// How many frames it had so far.
    pub children: Cell<u32>,
    /// Whether its window was told that it is complete.
    pub is_over: Cell<bool>,
    /// Whether it is not shown anymore.
    pub is_hidden: Cell<bool>,
    /// The status the server answered with.
    pub status: Cell<u16>,
    /// What addresses are relative to if its own does not help.
    pub fallback: RefCell<Option<Url>>,
    /// The base address a copy of a document took from the one it was made
    /// from, which holds while it has no `base` element of its own.
    pub copied: RefCell<Option<Url>>,
    /// The colour schemes of its `meta` elements and the version of the
    /// document they were read for.
    pub scheme: Cell<Option<(u64, u8)>>,
    /// Whether what shows it as a picture is dark, if something does.
    pub is_dark: Cell<Option<bool>>,
    /// The styles of its elements.
    pub looks: RefCell<Option<Rc<Looks>>>,
    /// The boxes of its elements.
    pub view: RefCell<Option<crate::scene::Kept>>,
    /// How far the window is scrolled.
    pub scroll: Cell<(f64, f64)>,
    /// How often the window or something in it was scrolled.
    pub scrolls: Cell<u64>,
    /// The dialogs that block the rest of the document, the last one on top.
    pub modals: RefCell<Vec<NodeRef>>,
    /// The sides it was scrolled towards last, clockwise from the top.
    pub scrolled_to: Cell<[bool; 4]>,
    /// The elements that are scrolled.
    pub scrolled: RefCell<Vec<NodeRef>>,
    /// What scroll containers were scrolled to last because a program or a link
    /// asked for it, with the place that brought them to.
    pub aims: RefCell<Vec<Aim>>,
    /// What was scrolled since programs were told last.
    pub scroll_events: RefCell<Vec<NodeRef>>,
    /// What scroll containers in it came to rest at.
    pub snaps: RefCell<Vec<crate::snap::Snap>>,
    /// The view transitions in it that are not over, as `ViewTransition`s.
    pub transitions: RefCell<Vec<Obj>>,
    /// Whether it was told that it is shown.
    pub is_revealed: Cell<bool>,
    /// What the document before it left for a view transition to it.
    pub crossing: RefCell<Option<crate::transition::Crossing>>,
    /// How it came to be shown.
    pub arrival: RefCell<Option<crate::crossing::Arrival>>,
    /// What reads the streams of markup that go into it.
    pub flows: RefCell<Vec<Obj>>,
    /// Elements with `content-visibility: auto` or a remembered size.
    pub skipping: RefCell<Vec<NodeRef>>,
    /// What the user changed in elements that can be edited.
    pub changes: crate::changes::Changes,
    /// Pictures that were loaded for it.
    pub album: crate::picture::Album,
    /// What was asked for ahead of its parser.
    pub ahead: RefCell<crate::ahead::Ahead>,
    /// How many style sheets scripts wait for.
    pub sheets_waiting: Cell<u32>,
    /// Whether what the parser inserted is being followed.
    pub is_following: Cell<bool>,
    /// The elements it is not drawn before: they name a part of it or ask for
    /// something that is not there yet.
    pub holders: RefCell<Vec<NodeRef>>,
    /// Its animations.
    pub motion: crate::motion::Motion,
    /// What is selected in it, as a `Selection`.
    pub selection: Cell<Option<Obj>>,
    /// When it got to each [`Moment`], or 0 for those that did not come yet.
    pub moments: Cell<[f64; 7]>,
    /// The line in the source where the script starts that the parser found.
    pub script_line: Cell<u32>,
}

/// What a scroll container was scrolled to because that was asked for.
#[derive(Clone, Copy, Debug)]
pub struct Aim {
    /// The element that is scrolled, or the document.
    pub scroller: NodeRef,
    /// What it was scrolled to.
    pub target: NodeRef,
    /// How far it was scrolled then.
    pub scroll: (f64, f64),
}

unsafe impl Trace for DocumentInfo {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.registry.trace(marker);
        self.current_script.trace(marker);
        self.focused.get().trace(marker);
        self.fullscreen.get().trace(marker);
        self.modals.borrow().trace(marker);
        for (popover, _) in self.popovers.borrow().iter() {
            popover.trace(marker);
        }
        self.target.get().trace(marker);
        self.holders.borrow().trace(marker);
        self.scrolled.borrow().trace(marker);
        for aim in self.aims.borrow().iter() {
            aim.scroller.trace(marker);
            aim.target.trace(marker);
        }
        self.scroll_events.borrow().trace(marker);
        self.snaps
            .borrow()
            .iter()
            .for_each(|snap| snap.trace(marker));
        self.changes.trace(marker);
        if let Some(looks) = &*self.looks.borrow() {
            looks.trace(marker);
        }
        self.transitions.borrow().trace(marker);
        if let Some(crossing) = &*self.crossing.borrow() {
            crossing.trace(marker);
        }
        self.flows.borrow().trace(marker);
        self.skipping.borrow().trace(marker);
        self.album.trace(marker);
        self.motion.trace(marker);
        self.selection.trace(marker);
        if let Some(parser) = &*self.parser.borrow() {
            parser.trace(marker);
        }
        self.xml.borrow().trace(marker);
        self.blocking.borrow().trace(marker);
        for list in [&self.deferred, &self.ordered, &self.soon] {
            list.borrow().iter().for_each(|script| script.trace(marker));
        }
    }
}

/// How far a document can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// Its source began to be read.
    Loading,
    /// It was read.
    Interactive,
    /// Programs began to be told that.
    ReadStart,
    /// Programs were told that.
    ReadEnd,
    /// It was complete.
    Complete,
    /// Programs began to be told that.
    LoadStart,
    /// Programs were told that.
    LoadEnd,
}

/// Returns what is known about a document.
#[inline]
pub fn info(document: NodeRef) -> Option<Gc<DocumentInfo>> {
    let info = document.as_document()?.info.get()?;
    Some(unsafe { Gc::from_ptr(info.as_ptr().cast()) })
}

/// Returns the interface of a document.
pub fn interface_of(document: NodeRef) -> Interface {
    if info(document).is_some_and(|info| info.is_made_xml.get()) {
        Interface::named("XMLDocument")
    } else {
        Interface::named("Document")
    }
}

/// Returns the address of documents that have none.
pub fn blank() -> Url {
    Url::parse("about:blank", None).expect("the address is valid")
}

impl Web {
    /// Makes an empty document.
    pub fn new_document(&self, mode: Mode, url: Url, content_type: &str) -> NodeRef {
        let document = Node::document(&self.heap, mode);
        let made = DocumentInfo {
            global: Cell::new(None),
            registry: Cell::new(None),
            url: RefCell::new(url),
            base: RefCell::default(),
            content_type: RefCell::new(content_type.to_owned()),
            encoding: Cell::new("UTF-8"),
            is_xml: Cell::new(false),
            is_made_xml: Cell::new(false),
            is_refreshing: Cell::new(false),
            refresh: RefCell::default(),
            ready: Cell::new(Ready::Complete),
            current_script: Cell::new(None),
            focused: Noted::new(None),
            fullscreen: Noted::new(None),
            popovers: RefCell::default(),
            is_focus_chosen: Cell::new(false),
            target: Noted::new(None),
            directives: RefCell::default(),
            parser: RefCell::default(),
            xml: RefCell::default(),
            writing: Cell::new(0),
            is_open: Cell::new(false),
            is_blocked: Cell::new(false),
            is_broken: Cell::new(false),
            is_loaded: Cell::new(false),
            blocking: RefCell::default(),
            soon: RefCell::default(),
            deferred: RefCell::default(),
            ordered: RefCell::default(),
            blockers: Cell::new(0),
            drawings: RefCell::default(),
            referrer: RefCell::default(),
            policy: RefCell::default(),
            csp: RefCell::default(),
            has_inherited_csp: Cell::new(false),
            modified: RefCell::default(),
            no_write: Cell::new(0),
            bars_write: Cell::new(0),
            takes_shadows: Cell::new(false),
            is_editable: Cell::new(false),
            number: Cell::new(self.next_number()),
            children: Cell::new(0),
            is_over: Cell::new(false),
            is_hidden: Cell::new(false),
            status: Cell::new(200),
            fallback: RefCell::default(),
            copied: RefCell::default(),
            scheme: Cell::new(None),
            is_dark: Cell::new(None),
            looks: RefCell::default(),
            album: crate::picture::Album::default(),
            ahead: RefCell::default(),
            sheets_waiting: Cell::new(0),
            is_following: Cell::new(false),
            holders: RefCell::default(),
            view: RefCell::default(),
            motion: crate::motion::Motion::default(),
            selection: Cell::new(None),
            moments: Cell::default(),
            script_line: Cell::new(0),
            scroll: Cell::default(),
            scrolls: Cell::new(0),
            modals: RefCell::default(),
            scrolled_to: Cell::default(),
            scrolled: RefCell::default(),
            aims: RefCell::default(),
            scroll_events: RefCell::default(),
            snaps: RefCell::default(),
            transitions: RefCell::default(),
            is_revealed: Cell::new(false),
            crossing: RefCell::default(),
            arrival: RefCell::default(),
            flows: RefCell::default(),
            skipping: RefCell::default(),
            changes: crate::changes::Changes::default(),
        };
        let made = self.heap.alloc(made);
        document_of(document).info.set(Some(made.erase()));
        document
    }

    /// Gives the copy of a document what the platform knows about it.
    pub fn copy_document_info(&self, from: NodeRef, to: NodeRef) {
        let Some(old) = info(from) else { return };
        let url = old.url.borrow().clone();
        let mode = document_of(from).mode.get();
        let made = self.new_document(mode, url, &old.content_type.borrow());
        let made_info = info(made).expect("just made");
        made_info.is_xml.set(old.is_xml.get());
        made_info.is_made_xml.set(old.is_made_xml.get());
        made_info.encoding.set(old.encoding.get());
        let takes_shadows = old.takes_shadows.get() || old.global.get().is_some();
        made_info.takes_shadows.set(takes_shadows);
        *made_info.fallback.borrow_mut() = old.fallback.borrow().clone();
        *made_info.copied.borrow_mut() = Some(self.base_url(from));
        document_of(to).info.set(document_of(made).info.get());
    }

    /// Returns the address others in a document are relative to.
    pub fn base_url(&self, document: NodeRef) -> Url {
        let Some(info) = info(document) else {
            return blank();
        };
        let version = document_of(document).version.get();
        if let Some((known, url)) = &*info.base.borrow()
            && *known == version
        {
            return url.clone();
        }
        let own = info.url.borrow().clone();
        let fallback = if own.scheme() == "about" {
            info.fallback.borrow().clone().unwrap_or(own)
        } else {
            own
        };
        let mut nodes = document.descendants();
        let base = nodes.find(|node| {
            node.is_html(name::base)
                && node
                    .as_element()
                    .is_some_and(|base| base.has_attribute(name::href))
        });
        let href = base.and_then(|base| {
            let href = base.as_element()?.attribute(name::href)?.to_string();
            Url::parse(&href, Some(&fallback))
        });
        let href = href.filter(|url| !["data", "javascript"].contains(&url.scheme()));
        let url = href
            .or_else(|| info.copied.borrow().clone())
            .unwrap_or(fallback);
        *info.base.borrow_mut() = Some((version, url.clone()));
        url
    }

    /// Returns the encoding queries of addresses in a document are written in.
    pub fn encoding_in(&self, document: NodeRef) -> Encoding {
        let name = info(document).map_or("UTF-8", |info| info.encoding.get());
        match name {
            "UTF-8" => Encoding::UTF_8,
            name => Encoding::for_label(name)
                .unwrap_or(Encoding::UTF_8)
                .output(),
        }
    }

    /// Returns the address a text in a document stands for.
    pub fn resolve_url(&self, document: NodeRef, text: &str) -> Option<Url> {
        let encoding = self.encoding_in(document);
        Url::parse_encoded(text, Some(&self.base_url(document)), encoding)
    }

    /// Returns the address a text stands for no matter what the encoding of the
    /// document is.
    pub fn resolve_plain_url(&self, document: NodeRef, text: &str) -> Option<Url> {
        Url::parse(text, Some(&self.base_url(document)))
    }

    /// Changes how far a document is and tells it.
    pub fn set_ready(&self, document: NodeRef, ready: Ready) {
        let Some(info) = info(document) else { return };
        if info.ready.replace(ready) != ready {
            match ready {
                Ready::Interactive => self.note_moment(document, Moment::Interactive),
                Ready::Complete => self.note_moment(document, Moment::Complete),
                Ready::Loading => {}
            }
            event::fire_at(self, document, "readystatechange", 0);
            self.check_fonts(document);
            if ready == Ready::Complete {
                self.start_refresh(document);
            }
        }
    }

    /// Returns when the document of the current window got somewhere, in
    /// milliseconds since the start of its time, or 0.
    pub fn moment(&self, moment: Moment) -> f64 {
        let own = info(self.document());
        own.map_or(0.0, |own| own.moments.get()[moment as usize])
    }

    /// Notes when a document got somewhere for the first time.
    pub fn note_moment(&self, document: NodeRef, moment: Moment) {
        let scope = self.global_for(document).and_then(|own| self.scope_of(own));
        if let (Some(info), Some(scope)) = (info(document), scope) {
            let mut moments = info.moments.get();
            let own = &mut moments[moment as usize];
            if *own == 0.0 {
                *own = scope.now().max(0.1);
            }
            info.moments.set(moments);
        }
    }

    /// Reports whether the user is in a document or a frame in it.
    pub fn has_focus(&self, document: NodeRef) -> bool {
        let window = self.global_for(document);
        if window.is_some_and(|window| self.is_unseen(window)) {
            return false;
        }
        let mut document = document;
        while let Some(global) = self.global_for(document)
            && let Some(scope) = self.scope_of(global)
            && let Some(frame) = scope.window().frame.get()
        {
            document = frame.owner();
            if info(document).and_then(|info| info.focused.get()) != Some(frame) {
                return false;
            }
        }
        let is_used = |global| self.is_watched.get() || !self.place(global).is_left.get();
        self.global_for(document).is_some_and(is_used)
    }

    /// Reports whether people cannot see a document.
    fn is_hidden(&self, document: NodeRef) -> bool {
        let is_left = info(document).is_some_and(|info| info.is_hidden.get());
        is_left
            || self
                .global_for(document)
                .is_none_or(|global| self.is_unseen(global))
    }

    /// Makes the document programs get from `createHTMLDocument`.
    fn new_html_document(&self, title: Option<&str>) -> NodeRef {
        let document = self.new_document(Mode::Html, blank(), "text/html");
        let heap = &self.heap;
        let doctype = Node::doctype(heap, document, name::html, String::new(), String::new());
        document.append(doctype);
        let html = Node::html(heap, document, name::html);
        document.append(html);
        let head = Node::html(heap, document, name::head);
        html.append(head);
        if let Some(title) = title {
            let element = Node::html(heap, document, name::title);
            element.append(Node::text(heap, document, title));
            head.append(element);
        }
        html.append(Node::html(heap, document, name::body));
        document
    }
}

/// Returns a node as a document.
pub fn document_of(node: NodeRef) -> &'static Document {
    let document: *const Document = node.as_document().expect("the node is a document");
    unsafe { &*document }
}

/// Returns what is known about the document of an object.
fn own_info(web: &Web, this: Obj) -> Gc<DocumentInfo> {
    let node = web.node(this);
    if let Some(info) = info(node) {
        return info;
    }
    let (mode, kind) = match document_of(node).mode.get() {
        Mode::Html => (Mode::Html, "text/html"),
        Mode::Xml => (Mode::Xml, "application/xhtml+xml"),
    };
    let made = web.new_document(mode, blank(), kind);
    document_of(node).info.set(document_of(made).info.get());
    info(node).expect("it was just set")
}

/// Returns the window that still shows a document.
fn shown_global(web: &Web, this: Obj) -> Option<Obj> {
    let global = own_info(web, this).global.get()?;
    let scope = web.scope_of(global)?;
    let is_shown = scope.document() == web.node(this) && !scope.window().is_closed.get();
    is_shown.then_some(global)
}

/// Returns the first element of a document.
pub fn root_element(document: NodeRef) -> Option<NodeRef> {
    document
        .children()
        .find(|node| node.kind() == Kind::Element)
}

/// Returns the `html` element.
fn html_element(document: NodeRef) -> Option<NodeRef> {
    root_element(document).filter(|node| node.is_html(name::html))
}

/// Returns the `head` element.
pub fn head_of(document: NodeRef) -> Option<NodeRef> {
    html_element(document)?
        .children()
        .find(|node| node.is_html(name::head))
}

/// Returns the `body` or `frameset` element.
pub fn body_of(document: NodeRef) -> Option<NodeRef> {
    html_element(document)?
        .children()
        .find(|node| node.is_html(name::body) || node.is_html(name::frameset))
}

/// Joins words with single spaces.
pub fn collapse(text: &str) -> String {
    let mut words = text
        .split(['\t', '\n', '\x0c', '\r', ' '])
        .filter(|word| !word.is_empty());
    let mut out = words.next().unwrap_or("").to_owned();
    for word in words {
        out.push(' ');
        out.push_str(word);
    }
    out
}

/// Returns the element that holds the title.
fn title_element(document: NodeRef) -> Option<NodeRef> {
    let is_svg = |node: NodeRef, local: Atom| {
        node.as_element()
            .is_some_and(|element| element.namespace == Namespace::Svg && element.local == local)
    };
    match root_element(document) {
        Some(root) if is_svg(root, name::svg) => {
            root.children().find(|node| is_svg(*node, name::title))
        }
        Some(root)
            if root
                .as_element()
                .is_some_and(|root| matches!(root.namespace, Namespace::Html | Namespace::Svg)) =>
        {
            document
                .descendants()
                .find(|node| node.is_html(name::title))
        }
        _ => None,
    }
}

/// Returns the title of a document.
pub fn title_of(document: NodeRef) -> String {
    let Some(title) = title_element(document) else {
        return String::new();
    };
    let mut text = String::new();
    for node in title.children() {
        if let Some(part) = node.as_text() {
            text.push_str(&part);
        }
    }
    collapse(&text)
}

/// Changes the title.
fn set_title(web: &Web, this: Obj, args: &[Value]) -> Result {
    let document = web.node(this);
    let text = web.string(args[0]);
    let mut title = title_element(document);
    let root = root_element(document);
    if title.is_none() {
        let Some(root) = root else {
            return Ok(Value::UNDEFINED);
        };
        let element = root.as_element();
        let namespace = element.map(|root| root.namespace);
        let is_svg_root = element.is_some_and(|root| root.local == name::svg);
        if namespace == Some(Namespace::Svg) && !is_svg_root {
            return Ok(Value::UNDEFINED);
        }
        if namespace == Some(Namespace::Svg) {
            let made = Node::element(
                &web.heap,
                document,
                Namespace::Svg,
                Atom::EMPTY,
                name::title,
            );
            web.insert(root, made, root.first())?;
            title = Some(made);
        } else if let Some(head) = head_of(document) {
            let made = Node::html(&web.heap, document, name::title);
            web.insert(head, made, None)?;
            title = Some(made);
        }
    }
    if let Some(title) = title {
        crate::node::set_text(web, title, &text);
    }
    Ok(Value::UNDEFINED)
}

/// Replaces the body.
fn set_body(web: &Web, this: Obj, args: &[Value]) -> Result {
    let document = web.node(this);
    let made = web.as_node(args[0]);
    let Some(made) = made.filter(|node| node.is_html(name::body) || node.is_html(name::frameset))
    else {
        let message = "The new body element is of the wrong type";
        return Err(web.fail_dom("HierarchyRequestError", message));
    };
    match (body_of(document), root_element(document)) {
        (Some(old), _) if old == made => {}
        (Some(old), Some(root)) => web.replace(root, made, old)?,
        (None, Some(root)) => web.insert(root, made, None)?,
        _ => {
            let message = "No document element exists";
            return Err(web.fail_dom("HierarchyRequestError", message));
        }
    }
    Ok(Value::UNDEFINED)
}

/// Returns the name given with `is` in an argument.
fn is_name(web: &Web, options: Value) -> Atom {
    let name = web.string_field(options, "is");
    name.map_or(Atom::EMPTY, |name| Atom::new(&name))
}

/// Makes an element by name.
fn create_element(web: &Web, this: Obj, args: &[Value]) -> Result {
    let document = web.node(this);
    let mut name = web.string(args[0]);
    if !is_element_name(&name) {
        let message = format!("The tag name provided ('{name}') is not a valid name.");
        return Err(web.fail_dom("InvalidCharacterError", &message));
    }
    let is_html = document_of(document).mode.get() == Mode::Html;
    if is_html {
        name.make_ascii_lowercase();
    }
    let info = own_info(web, this);
    let is_xhtml = &*info.content_type.borrow() == "application/xhtml+xml";
    let namespace = if is_html || is_xhtml {
        Namespace::Html
    } else {
        Namespace::None
    };
    let is = is_name(web, args[1]);
    let local = Atom::new(&name);
    let registry = web
        .chosen_registry(document, args[1])?
        .unwrap_or_else(|| web.document_registry(document));
    let made = web.create_element_in(registry, document, namespace, Atom::EMPTY, local, is, true);
    Ok(web.wrap(made))
}

/// Makes an element by namespace and name.
fn create_element_ns(web: &Web, this: Obj, args: &[Value]) -> Result {
    let document = web.node(this);
    let (url, name) = (web.string(args[0]), web.string(args[1]));
    let (namespace, prefix, local) = split_name(web, &url, &name, false)?;
    let is = is_name(web, args[2]);
    let registry = web
        .chosen_registry(document, args[2])?
        .unwrap_or_else(|| web.document_registry(document));
    let made = web.create_element_in(registry, document, namespace, prefix, local, is, true);
    Ok(web.wrap(made))
}

/// Makes an attribute.
fn create_attribute(web: &Web, document: NodeRef, attribute: Attribute) -> Value {
    web.wrap(Node::attr(&web.heap, document, attribute))
}

/// The document of the window a `DOMParser` was made in.
struct ParserData(NodeRef);

unsafe impl Trace for ParserData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the document an implementation belongs to.
struct ImplementationData(NodeRef);

unsafe impl Trace for ImplementationData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Makes a document as XML programs want it.
fn create_document(web: &Web, _: Obj, args: &[Value]) -> Result {
    let url = web.string(args[0]);
    let name = web.string(args[1]);
    let namespace = Namespace::from_url(&url);
    let content_type = match namespace {
        Namespace::Html => "application/xhtml+xml",
        Namespace::Svg => "image/svg+xml",
        _ => "application/xml",
    };
    let document = web.new_document(Mode::Xml, blank(), content_type);
    info(document).expect("just made").is_xml.set(true);
    info(document).expect("just made").is_made_xml.set(true);
    let mut element = None;
    if !name.is_empty() {
        let (namespace, prefix, local) = split_name(web, &url, &name, false)?;
        element = Some(web.create_element(document, namespace, prefix, local, Atom::EMPTY, true));
    }
    if let Some(doctype) = web.as_node(args[2]) {
        web.insert(document, doctype, None)?;
    }
    if let Some(element) = element {
        web.insert(document, element, None)?;
    }
    Ok(web.wrap(document))
}

/// Returns elements a document lists, which are the same object each time.
fn listed(web: &Web, this: Obj, name: &'static str, pick: fn(NodeRef, NodeRef) -> bool) -> Result {
    web.kept(this, name, || {
        Ok(collection::elements(
            web,
            web.node(this),
            Filter::Picked(pick),
        ))
    })
}

/// Reports whether an element has an attribute.
fn has(node: NodeRef, local: Atom) -> bool {
    node.as_element()
        .is_some_and(|element| element.has_attribute(local))
}

/// Reports whether an element can be reached by name as a property of the
/// document.
fn goes_by(node: NodeRef, wanted: &str) -> bool {
    let Some(element) = node
        .as_element()
        .filter(|element| element.namespace == Namespace::Html)
    else {
        return false;
    };
    let is_name = element
        .attribute(name::name)
        .is_some_and(|name| *name == *wanted);
    let is_id = element.id() == *wanted;
    match element.local {
        name::embed | name::form | name::iframe => is_name,
        name::img => is_name || (is_id && has(node, name::name) && !name_is_empty(node)),
        name::object => is_name || is_id,
        _ => false,
    }
}

/// Reports whether the name of an element is empty.
fn name_is_empty(node: NodeRef) -> bool {
    node.as_element()
        .and_then(|element| element.attribute(name::name).map(|name| name.is_empty()))
        .unwrap_or(true)
}

/// The properties of a document.
pub static RULES: Rules = Rules {
    named: Some(|web, object, wanted| {
        let document = web.node(object);
        if wanted.is_empty() || Atom::find(wanted).is_none() && !has_names(document) {
            return None;
        }
        let nodes: Vec<NodeRef> = document
            .descendants()
            .filter(|node| goes_by(*node, wanted))
            .collect();
        match nodes[..] {
            [] => None,
            [one] if one.is_html(name::iframe) => {
                let window = crate::info::info(one).and_then(|info| info.window.get());
                Some(window.map_or_else(|| web.wrap(one), |window| web.outer_of(window)))
            }
            [one] => Some(web.wrap(one)),
            _ => {
                let wanted = Atom::new(wanted);
                let list = collection::elements(web, document, Filter::Goes(goes_by, wanted));
                Some(list.into())
            }
        }
    }),
    names: Some(|web, object| {
        let document = web.node(object);
        let mut names: Vec<String> = Vec::new();
        for node in document.descendants() {
            let Some(element) = node.as_element() else {
                continue;
            };
            let name = element.attribute(name::name).map(|name| name.to_string());
            for name in [Some(element.id().to_string()), name].into_iter().flatten() {
                if !name.is_empty() && goes_by(node, &name) && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }),
    ..Rules::NONE
};

/// Reports whether any element of a document has a name.
fn has_names(document: NodeRef) -> bool {
    document.descendants().any(|node| has(node, name::name))
}

/// Fails for documents whose source programs cannot write.
fn check_writable(web: &Web, this: Obj, method: &str) -> Result<()> {
    if own_info(web, this).bars_write.get() > 0 {
        let message = format!("The document is being changed, which {method}() must not do.");
        return Err(web.fail_dom("InvalidStateError", &message));
    }
    if document_of(web.node(this)).mode.get() == Mode::Html {
        return Ok(());
    }
    let message = format!("Only HTML documents support {method}().");
    Err(web.fail_dom("InvalidStateError", &message))
}

/// Checks that a document may use cookies.
///
/// # Errors
///
/// Fails if it belongs to no origin.
fn check_cookies(web: &Web, document: NodeRef) -> Result<()> {
    let scope = web.global_for(document).and_then(|it| web.scope_of(it));
    if scope.is_some_and(|scope| scope.origin.borrow().is_opaque()) {
        let message = "Access is denied for this document: it belongs to no origin.";
        return Err(web.fail_dom("SecurityError", message));
    }
    Ok(())
}

/// Opens a document to be written anew.
fn open(web: &Web, this: Obj, args: &[Value]) -> Result {
    if args.len() > 2 {
        let Some(global) = own_info(web, this).global.get() else {
            let message = "The document has no window.";
            return Err(web.fail_dom("InvalidAccessError", message));
        };
        return crate::navigation::open(web, global, args);
    }
    check_writable(web, this, "open")?;
    let from = web.running_realm().unwrap_or_else(|| web.realm()).global;
    let from = web.scope_of(from).map(|scope| scope.document());
    web.open_document(web.node(this), from);
    Ok(this.into())
}

/// Writes into the source of a document.
fn write(web: &Web, this: Obj, args: &[Value], end: &str) -> Result {
    let document = web.node(this);
    let info = own_info(web, this);
    let mut text = String::new();
    let mut is_trusted = true;
    for value in args {
        let vouched = crate::trusted::html_of(*value);
        is_trusted &= vouched.is_some();
        text.push_str(&web.string(vouched.unwrap_or(*value)));
    }
    if !is_trusted {
        let sink = if end.is_empty() {
            "Document write"
        } else {
            "Document writeln"
        };
        let given = web.text(&text);
        text = web.compliant_for(document, given, crate::trusted::Trust::Html, sink)?;
    }
    check_writable(web, this, "write")?;
    text.push_str(end);
    if info.no_write.get() > 0 {
        return Ok(Value::UNDEFINED);
    }
    let is_reading = info.parser.borrow().is_some() || info.xml.borrow().is_some();
    if !is_reading || (info.writing.get() == 0 && !info.is_open.get()) {
        open(web, this, &[])?;
    }
    web.write_source(document, &text);
    Ok(Value::UNDEFINED)
}

/// Returns the elements that are in front at a point: those with layout come
/// later.
fn active_element(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    let document = node.owner();
    let focused = info(document).and_then(|info| info.focused.get());
    let top = root(node);
    let mut shown = focused;
    while let Some(at) = shown {
        let at_root = root(at);
        if at_root == top {
            break;
        }
        shown = at_root.as_shadow().map(|shadow| shadow.host);
    }
    if shown.is_none() && node == document {
        shown = body_of(document).or_else(|| root_element(document));
    }
    Ok(web.wrap_or_null(shown))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Document",
        &[
            call(NEW, |web, proto, _| {
                let document = web.new_document(Mode::Xml, blank(), "application/xml");
                let interface = Interface::named("Document");
                Ok(web.wrap_with(document, interface, proto).into())
            }),
            call("implementation", |web, this, _| {
                web.kept(this, "implementation", || {
                    let interface = Interface::named("DOMImplementation");
                    Ok(web.new_platform(interface, ImplementationData(web.node(this))))
                })
            }),
            call("URL", |web, this, _| {
                Ok(web.text(&own_info(web, this).url.borrow().to_string()))
            }),
            call("documentURI", |web, this, _| {
                Ok(web.text(&own_info(web, this).url.borrow().to_string()))
            }),
            call("compatMode", |web, this, _| {
                let quirks = document_of(web.node(this)).quirks.get();
                let is_quirky = quirks == Quirks::Yes;
                Ok(web.text(if is_quirky {
                    "BackCompat"
                } else {
                    "CSS1Compat"
                }))
            }),
            call("characterSet", |web, this, _| {
                Ok(web.text(own_info(web, this).encoding.get()))
            }),
            call("charset", |web, this, _| {
                Ok(web.text(own_info(web, this).encoding.get()))
            }),
            call("inputEncoding", |web, this, _| {
                Ok(web.text(own_info(web, this).encoding.get()))
            }),
            call("contentType", |web, this, _| {
                Ok(web.text(&own_info(web, this).content_type.borrow()))
            }),
            call("doctype", |web, this, _| {
                let mut children = web.node(this).children();
                Ok(web.wrap_or_null(children.find(|node| node.kind() == Kind::Doctype)))
            }),
            call("documentElement", |web, this, _| {
                Ok(web.wrap_or_null(root_element(web.node(this))))
            }),
            call("createElement", create_element),
            call("createElementNS", create_element_ns),
            call("createDocumentFragment", |web, this, _| {
                Ok(web.wrap(Node::fragment(&web.heap, web.node(this))))
            }),
            call("createTextNode", |web, this, args| {
                let text = web.string(args[0]);
                Ok(web.wrap(Node::text(&web.heap, web.node(this), text)))
            }),
            call("createCDATASection", |web, this, args| {
                let document = web.node(this);
                if document_of(document).mode.get() == Mode::Html {
                    let message = "This operation is not supported for HTML documents.";
                    return Err(web.fail_dom("NotSupportedError", message));
                }
                let text = web.string(args[0]);
                if text.contains("]]>") {
                    let message = "String cannot contain ']]>'.";
                    return Err(web.fail_dom("InvalidCharacterError", message));
                }
                Ok(web.wrap(Node::cdata(&web.heap, document, text)))
            }),
            call("createComment", |web, this, args| {
                let text = web.string(args[0]);
                Ok(web.wrap(Node::comment(&web.heap, web.node(this), text)))
            }),
            call("createProcessingInstruction", |web, this, args| {
                let (target, text) = (web.string(args[0]), web.string(args[1]));
                let is_name = crate::xml::is_name(&target) && !crate::html::has_lone(args[0]);
                if !is_name || text.contains("?>") {
                    let message = format!("The target provided ('{target}') is not a valid name.");
                    return Err(web.fail_dom("InvalidCharacterError", &message));
                }
                let target = Atom::new(&target);
                let made = Node::instruction(&web.heap, web.node(this), target, text);
                Ok(web.wrap(made))
            }),
            call("importNode", |web, this, args| {
                let node = web.as_node(args[0]).expect("the argument was converted");
                if matches!(node.kind(), Kind::Document | Kind::Shadow) {
                    let message = "The node provided cannot be imported.";
                    return Err(web.fail_dom("NotSupportedError", message));
                }
                let document = web.node(this);
                let is_dictionary = args[1].as_object().is_some();
                let deep = if is_dictionary {
                    !web.flag(args[1], "selfOnly")
                } else {
                    args[1] == Value::TRUE
                };
                let fallback = web
                    .chosen_registry(document, args[1])?
                    .unwrap_or_else(|| web.document_registry(document));
                Ok(web.wrap(web.clone_into_registry(node, document, deep, fallback)))
            }),
            call("adoptNode", |web, this, args| {
                let node = web.as_node(args[0]).expect("the argument was converted");
                match node.kind() {
                    Kind::Document => {
                        let message =
                            "The node provided is of type '#document', which may not be adopted.";
                        return Err(web.fail_dom("NotSupportedError", message));
                    }
                    Kind::Shadow => {
                        let message =
                            "The node provided is a shadow root, which may not be adopted.";
                        return Err(web.fail_dom("HierarchyRequestError", message));
                    }
                    _ => web.adopt(node, web.node(this)),
                }
                Ok(args[0])
            }),
            call("createAttribute", |web, this, args| {
                let document = web.node(this);
                let mut name = web.string(args[0]);
                if name.is_empty()
                    || name.contains(['\0', '\t', '\n', '\x0c', '\r', ' ', '/', '=', '>'])
                {
                    let message = "The name provided is not a valid name.";
                    return Err(web.fail_dom("InvalidCharacterError", message));
                }
                if document_of(document).mode.get() == Mode::Html {
                    name.make_ascii_lowercase();
                }
                let made = Attribute::new(Atom::new(&name), "");
                Ok(create_attribute(web, document, made))
            }),
            call("createAttributeNS", |web, this, args| {
                let (url, name) = (web.string(args[0]), web.string(args[1]));
                let (namespace, prefix, local) = split_name(web, &url, &name, true)?;
                let made = Attribute {
                    namespace,
                    prefix,
                    local,
                    value: "".into(),
                };
                Ok(create_attribute(web, web.node(this), made))
            }),
            call("createEvent", |web, _, args| {
                event::create_event(web, &web.string(args[0]))
            }),
            call("createRange", |web, this, _| {
                let point = (web.node(this), 0);
                Ok(web.new_range(point, point).into())
            }),
            call("createNodeIterator", |web, _, args| {
                Ok(crate::range::new_walk(web, Interface::named("NodeIterator"), args).into())
            }),
            call("createTreeWalker", |web, _, args| {
                Ok(crate::range::new_walk(web, Interface::named("TreeWalker"), args).into())
            }),
            call("defaultView", |web, this, _| {
                let global = own_info(web, this).global.get();
                Ok(global.map_or(Value::NULL, |global| web.outer_of(global)))
            }),
            call("readyState", |web, this, _| {
                Ok(web.text(match own_info(web, this).ready.get() {
                    Ready::Loading => "loading",
                    Ready::Interactive => "interactive",
                    Ready::Complete => "complete",
                }))
            }),
            call("currentScript", |web, this, _| {
                Ok(web.wrap_or_null(own_info(web, this).current_script.get()))
            }),
            call("head", |web, this, _| {
                Ok(web.wrap_or_null(head_of(web.node(this))))
            }),
            both(
                "body",
                |web, this, _| Ok(web.wrap_or_null(body_of(web.node(this)))),
                set_body,
            ),
            both(
                "title",
                |web, this, _| Ok(web.text(&title_of(web.node(this)))),
                set_title,
            ),
            both(
                "dir",
                |web, this, _| {
                    let value = html_element(web.node(this)).and_then(|html| {
                        let dir = html
                            .as_element()?
                            .attribute(name::dir)?
                            .to_ascii_lowercase();
                        ["ltr", "rtl", "auto"]
                            .contains(&dir.as_str())
                            .then_some(dir)
                    });
                    Ok(web.text(&value.unwrap_or_default()))
                },
                |web, this, args| {
                    if let Some(html) = html_element(web.node(this)) {
                        web.set_attribute(html, name::dir, &web.string(args[0]));
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("images", |web, this, _| {
                listed(web, this, "images", |_, node| node.is_html(name::img))
            }),
            call("embeds", |web, this, _| {
                listed(web, this, "embeds", |_, node| node.is_html(name::embed))
            }),
            call("plugins", |web, this, _| {
                listed(web, this, "embeds", |_, node| node.is_html(name::embed))
            }),
            call("links", |web, this, _| {
                listed(web, this, "links", |_, node| {
                    (node.is_html(name::a) || node.is_html(name::area)) && has(node, name::href)
                })
            }),
            call("forms", |web, this, _| {
                listed(web, this, "forms", |_, node| node.is_html(name::form))
            }),
            call("scripts", |web, this, _| {
                listed(web, this, "scripts", |_, node| node.is_html(name::script))
            }),
            call("anchors", |web, this, _| {
                listed(web, this, "anchors", |_, node| {
                    node.is_html(name::a) && has(node, name::name)
                })
            }),
            call("applets", |web, this, _| {
                listed(web, this, "applets", |_, _| false)
            }),
            call("all", |web, this, _| {
                web.kept(this, "all", || {
                    Ok(collection::elements(web, web.node(this), Filter::Tag(None)))
                })
            }),
            call("getElementsByName", |web, this, args| {
                let name = Atom::new(&web.string(args[0]));
                Ok(collection::live(web, web.node(this), Filter::Named(name)).into())
            }),
            call("write", |web, this, args| write(web, this, args, "")),
            call("writeln", |web, this, args| write(web, this, args, "\n")),
            call("open", open),
            call("close", |web, this, _| {
                check_writable(web, this, "close")?;
                web.close_document(web.node(this));
                Ok(Value::UNDEFINED)
            }),
            call("webkitIsFullScreen", |web, this, _| {
                let shown = web.get_value(this.into(), web.key("fullscreenElement"))?;
                Ok(shown.as_object().is_some().into())
            }),
            call("hasFocus", |web, this, _| {
                Ok(web.has_focus(web.node(this)).into())
            }),
            call("hidden", |web, this, _| {
                Ok(web.is_hidden(web.node(this)).into())
            }),
            call("visibilityState", |web, this, _| {
                let is_hidden = web.is_hidden(web.node(this));
                Ok(web.text(if is_hidden { "hidden" } else { "visible" }))
            }),
            call("location", |web, this, _| match shown_global(web, this) {
                Some(global) => web.get_value(web.outer_of(global), web.key("location")),
                None => Ok(Value::NULL),
            }),
            both(
                "domain",
                |web, this, _| Ok(web.text(&crate::origin::domain_of(web, web.node(this)))),
                |web, this, args| {
                    crate::origin::set_domain(web, web.node(this), &web.string(args[0]))?;
                    Ok(Value::UNDEFINED)
                },
            ),
            call("referrer", |web, this, _| {
                Ok(web.text(&own_info(web, this).referrer.borrow()))
            }),
            both(
                "cookie",
                |web, this, _| {
                    check_cookies(web, web.node(this))?;
                    let url = own_info(web, this).url.borrow().clone();
                    let site = web.global_for(web.node(this));
                    let site = site.map(|global| web.site_around(global));
                    Ok(web.text(&web.client.cookies(&url, site.as_ref())))
                },
                |web, this, args| {
                    check_cookies(web, web.node(this))?;
                    let url = own_info(web, this).url.borrow().clone();
                    let text = web.string(args[0]);
                    let site = web.global_for(web.node(this));
                    let site = site.map(|global| web.site_around(global));
                    web.client.set_cookie(&url, &text, site.as_ref());
                    Ok(Value::UNDEFINED)
                },
            ),
            call("lastModified", |web, this, _| {
                Ok(web.text(&web.stamp(&own_info(web, this).modified.borrow())))
            }),
            call("scrollingElement", |web, this, _| {
                let document = web.node(this);
                let is_quirky = document_of(document).quirks.get() == Quirks::Yes;
                let found = if is_quirky {
                    body_of(document)
                } else {
                    root_element(document)
                };
                Ok(web.wrap_or_null(found))
            }),
            both(
                "designMode",
                |web, this, _| {
                    let is_on = own_info(web, this).is_editable.get();
                    Ok(web.text(if is_on { "on" } else { "off" }))
                },
                |web, this, args| {
                    let text = web.string(args[0]).to_ascii_lowercase();
                    if text == "on" || text == "off" {
                        own_info(web, this).is_editable.set(text == "on");
                        web.node(this).touch();
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "Document ShadowRoot",
        &[call("activeElement", active_element)],
    ),
    (
        "DOMImplementation",
        &[
            call("createDocumentType", |web, this, args| {
                let name = web.string(args[0]);
                if name.contains(['\0', '\t', '\n', '\x0c', '\r', ' ', '>']) {
                    let message = "The qualified name provided is not valid.";
                    return Err(web.fail_dom("InvalidCharacterError", message));
                }
                let owner = data::<ImplementationData>(&this).map(|data| data.0);
                let made = Node::doctype(
                    &web.heap,
                    owner.unwrap_or_else(|| web.document()),
                    Atom::new(&name),
                    web.string(args[1]),
                    web.string(args[2]),
                );
                Ok(web.wrap(made))
            }),
            call("createDocument", create_document),
            call("createHTMLDocument", |web, _, args| {
                let title = (!args[0].is_undefined()).then(|| web.string(args[0]));
                Ok(web.wrap(web.new_html_document(title.as_deref())))
            }),
            call("hasFeature", |_, _, _| Ok(Value::TRUE)),
        ],
    ),
    (
        "DOMParser",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("DOMParser");
                let owner = web.document();
                let held = ParserData(owner);
                Ok(web.new_platform_with(proto, interface, held).into())
            }),
            call("parseFromString", |web, this, args| {
                let sink = "DOMParser parseFromString";
                let kind = web.string(args[1]);
                let is_html = kind == "text/html";
                let node = web.scope().document();
                let (text, wish) = match is_html {
                    true => {
                        let none = Value::UNDEFINED;
                        let made = web.compliant_markup(node, args[0], none, sink, false)?;
                        (made.0, made.1.settle(web)?)
                    }
                    false => {
                        let trust = crate::trusted::Trust::Html;
                        let text = web.compliant(args[0], trust, sink)?;
                        (web.string(text), crate::sanitizer::Wish::default())
                    }
                };
                let owner = data::<ParserData>(&this).map(|data| data.0);
                let url = owner
                    .and_then(info)
                    .map_or_else(blank, |info| info.url.borrow().clone());
                if is_html {
                    let made = crate::markup::parse_document(web, &text, url, false, wish.filter);
                    return Ok(web.wrap(made));
                }
                let document = web.new_document(Mode::Xml, url, &kind);
                info(document).expect("just made").is_xml.set(true);
                crate::xml::parse_document(web, document, &text);
                Ok(web.wrap(document))
            }),
        ],
    ),
    (
        "XMLSerializer",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("XMLSerializer");
                Ok(web.new_platform_with(proto, interface, ()).into())
            }),
            call("serializeToString", |web, _, args| {
                let node = web.as_node(args[0]).expect("the argument was converted");
                Ok(web.text(&crate::xml::write(web, node, true, false)?))
            }),
        ],
    ),
];
