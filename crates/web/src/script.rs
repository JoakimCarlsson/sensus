//! Loading documents and running their scripts.

use crate::csp::{Inline, Use};
use crate::document::{Moment, Ready, info};
use crate::event;
use crate::fetching::{Mode, Request};
use crate::node::is_connected;
use crate::web::Web;
use dom::{NodeRef, name};
use encoding::Encoding;
use gc::{Gc, Marker, Trace};
use html::{Parser, Step};
use js::object::Obj;
use js::string::JsStr;
use js::value::{Result, Value};
use js::vm::{Host, Module, Vm};
use js::{PromiseData, PromiseState};
use json::Json;
use std::cell::RefCell;
use std::rc::Rc;
use url::Url;

/// What a script consists of.
#[derive(Clone)]
pub enum Source {
    /// It is still being loaded.
    Waiting,
    /// Its text and address.
    Classic(Rc<String>, String),
    /// A module.
    Module(Gc<Module>),
    /// It cannot be loaded.
    Missing,
    /// A module that cannot be read or linked, as an array holding the error
    /// to report when its turn comes.
    Failed(Obj),
}

/// A script that runs later.
pub struct Pending {
    /// The element.
    pub node: NodeRef,
    /// What to run.
    pub source: RefCell<Source>,
}

unsafe impl Trace for Pending {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
        match &*self.source.borrow() {
            Source::Module(module) => module.trace(marker),
            Source::Failed(error) => error.trace(marker),
            _ => {}
        }
    }
}

/// When a script runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Turn {
    /// The parser waits for it.
    Blocking,
    /// After everything is parsed.
    Deferred,
    /// After those before it.
    Ordered,
    /// As soon as it is there.
    Soon,
}

/// What kind of script an element holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A plain script.
    Classic,
    /// A module.
    Module,
    /// A map of names to addresses of modules.
    ImportMap,
}

/// Reads bytes as text in the encoding they say or a fallback.
pub fn decode(bytes: &[u8], content_type: &str, fallback: Encoding) -> String {
    let named = content_type.split(';').skip(1).find_map(|part| {
        let (name, value) = part.split_once('=')?;
        let value = value.trim().trim_matches('"');
        name.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| Encoding::for_label(value))?
    });
    encoding::decode(bytes, named.unwrap_or(fallback))
}

/// Reports whether what a server says about something keeps it from running as a
/// plain script: that it is a picture, sound or a table, or that it is no
/// script and nobody may guess.
fn is_barred(response: &crate::fetching::Response) -> bool {
    let kind = response.mime();
    let is_other = kind.as_ref().is_some_and(|mime| {
        let starts = ["audio/", "image/", "video/"];
        starts.iter().any(|start| mime.essence.starts_with(start)) || mime.essence == "text/csv"
    });
    let options = response.all("x-content-type-options").next();
    let is_strict = options
        .and_then(|options| options.split(',').next())
        .map(|option| option.trim_matches([' ', '\t']))
        .is_some_and(|option| option.eq_ignore_ascii_case("nosniff"));
    is_other || is_strict && !kind.is_some_and(|mime| mime.is_script())
}

/// Reports whether a server says that something is a script.
fn is_script_response(response: &crate::fetching::Response) -> bool {
    response.mime().is_some_and(|mime| mime.is_script())
}

/// Reports whether an element is a script.
pub fn is_script(node: NodeRef) -> bool {
    node.as_element().is_some_and(|element| {
        element.local == name::script
            && matches!(
                element.namespace,
                dom::Namespace::Html | dom::Namespace::Svg
            )
    })
}

/// Reports whether a script was made by a program, which does not wait for
/// others.
pub fn is_loose(web: &Web, node: NodeRef) -> bool {
    let own = web.info(node);
    !own.is_started.get() && !own.is_parsed.get()
}

/// Reports whether a script of the parser runs right away, once the style
/// sheets before it are there.
fn waits_for_sheets(node: NodeRef) -> bool {
    let has_src = node.as_element().is_some_and(|element| {
        element.has_attribute(name::src)
            || element.namespace == dom::Namespace::Svg && element.has_attribute(name::href)
    });
    !has_src && kind_of(node) == Some(Kind::Classic)
}

/// Returns the kind of script an element holds, if it is one.
fn kind_of(node: NodeRef) -> Option<Kind> {
    const TYPES: [&str; 16] = [
        "application/ecmascript",
        "application/javascript",
        "application/x-ecmascript",
        "application/x-javascript",
        "text/ecmascript",
        "text/javascript",
        "text/javascript1.0",
        "text/javascript1.1",
        "text/javascript1.2",
        "text/javascript1.3",
        "text/javascript1.4",
        "text/javascript1.5",
        "text/jscript",
        "text/livescript",
        "text/x-ecmascript",
        "text/x-javascript",
    ];
    let element = node.as_element()?;
    let read = |local| element.attribute(local).map(|value| value.to_string());
    let is_typed = read(name::type_).is_some_and(|kind| !kind.is_empty());
    let kind = match (read(name::type_), read(name::language)) {
        (Some(kind), _) if kind.is_empty() => "text/javascript".to_owned(),
        (Some(kind), _) => kind,
        (None, Some(language)) if !language.is_empty() => format!("text/{language}"),
        _ => "text/javascript".to_owned(),
    };
    let kind = kind.to_ascii_lowercase();
    let essence = if is_typed {
        kind.trim_matches(|at: char| at.is_ascii_whitespace())
    } else {
        &kind
    };
    if TYPES.contains(&essence) {
        return Some(Kind::Classic);
    }
    match kind.as_str() {
        "module" => Some(Kind::Module),
        "importmap" => Some(Kind::ImportMap),
        _ => None,
    }
}

impl Web {
    /// Fills a new document from its source.
    pub fn load_source(&self, document: NodeRef, source: &str, content_type: &str) {
        let essence = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let info = info(document).expect("the document has data");
        info.ready.set(Ready::Loading);
        *info.content_type.borrow_mut() = if essence.is_empty() {
            "text/html".to_owned()
        } else {
            essence.clone()
        };
        let is_plain =
            essence.starts_with("text/") && essence != "text/html" && essence != "text/xml";
        let is_json = essence == "application/json" || essence.ends_with("+json");
        if essence.ends_with("/xml") || essence.ends_with("+xml") {
            crate::document::document_of(document)
                .mode
                .set(dom::Mode::Xml);
            *info.xml.borrow_mut() = Some(crate::xml::Parser::new(source));
            self.parse_on(document);
            return;
        }
        self.start_parser(document);
        if is_plain || is_json || essence == "application/javascript" {
            let mut text = String::from("<pre>");
            html::escape_text(&mut text, source);
            self.feed(document, &text);
        } else {
            self.feed(document, source);
        }
        self.end_source(document);
    }

    /// Gives a document a parser.
    pub fn start_parser(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        let options = html::Options {
            scripting: self.device.get().has_scripts,
            shadow_roots: true,
            srcdoc: info.url.borrow().to_string() == "about:srcdoc"
                || info.content_type.borrow().starts_with("image/"),
        };
        *info.parser.borrow_mut() = Some(Parser::new(document, options));
    }

    /// Adds to the source of a document and reads it.
    pub fn feed(&self, document: NodeRef, text: &str) {
        let info = info(document).expect("the document has data");
        if let Some(parser) = &mut *info.parser.borrow_mut() {
            parser.feed(text);
        }
        self.parse_on(document);
    }

    /// Says that nothing more comes for a document.
    pub fn end_source(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        if let Some(parser) = &mut *info.parser.borrow_mut() {
            parser.finish();
        }
        self.parse_on(document);
    }

    /// Reads the source of a document until it ends or a script must be there
    /// first.
    pub fn parse_on(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        loop {
            if info.is_blocked.get() {
                return;
            }
            let step = if info.xml.borrow().is_some() {
                self.read_xml(document)
            } else {
                let mut parser = info.parser.borrow_mut();
                let Some(parser) = &mut *parser else { return };
                self.heap.pause(|| parser.run(&self.heap))
            };
            self.follow_parser(document);
            match step {
                Step::NeedInput => return,
                Step::Script(node) => {
                    self.info(node).is_parsed.set(true);
                    if self.is_idle() {
                        self.checkpoint();
                    }
                    if info.sheets_waiting.get() > 0 && waits_for_sheets(node) {
                        info.held_script.set(Some(node));
                        info.is_blocked.set(true);
                        return;
                    }
                    self.run_parsed(document, node);
                }
                Step::Done => {
                    let parser = info.parser.borrow_mut().take();
                    if let Some(node) = parser.and_then(|parser| parser.unfinished()) {
                        self.warm_script(document, node);
                    }
                    info.xml.borrow_mut().take();
                    info.is_open.set(false);
                    self.end_parsing(document);
                    return;
                }
            }
        }
    }

    /// Runs what waited for style sheets.
    pub fn sheets_arrived(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        if info.sheets_waiting.get() > 0 {
            return;
        }
        if let Some(node) = info.held_script.take() {
            info.is_blocked.set(false);
            self.run_parsed(document, node);
            self.checkpoint();
            self.parse_on(document);
            return;
        }
        let ready = {
            let blocking = info.blocking.borrow();
            blocking.as_ref().and_then(|pending| {
                let source = pending.source.borrow().clone();
                (!matches!(source, Source::Waiting)).then_some((pending.node, source))
            })
        };
        if let Some((node, source)) = ready {
            self.script_arrived(node, source);
        } else if info.parser.borrow().is_none()
            && info.xml.borrow().is_none()
            && info.ready.get() == Ready::Interactive
        {
            self.run_deferred(document);
        }
    }

    /// Reads on in the XML of a document.
    fn read_xml(&self, document: NodeRef) -> Step {
        let info = info(document).expect("the document has data");
        let Some(mut parser) = info.xml.borrow_mut().take() else {
            return Step::Done;
        };
        let step = parser.run(self, document);
        *info.xml.borrow_mut() = Some(parser);
        step
    }

    /// Does what elements the parser inserted ask for.
    fn follow_parser(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        let added = {
            let mut parser = info.parser.borrow_mut();
            let mut xml = info.xml.borrow_mut();
            match (&mut *parser, &mut *xml) {
                (Some(parser), _) => parser.take_added(),
                (None, Some(xml)) => xml.take_added(),
                _ => Vec::new(),
            }
        };
        if added.is_empty() {
            return;
        }
        let added = self.hold(added);
        info.is_following.set(true);
        self.with_reactions(|| {
            for node in added.iter() {
                if node.shadow().is_some() {
                    self.has_shadows.set(true);
                }
                self.bind_parsed(*node);
                if let Some(parent) = node.parent() {
                    self.record(
                        parent,
                        crate::observer::Change::Children {
                            added: &[*node],
                            removed: &[],
                            previous: node.previous(),
                            next: node.next(),
                        },
                    );
                }
                self.try_upgrade(*node);
                if !is_script(*node) {
                    self.element_connected(*node);
                }
            }
        });
        info.is_following.set(false);
    }

    /// Runs a script the parser found.
    fn run_parsed(&self, document: NodeRef, node: NodeRef) {
        let info = info(document).expect("the document has data");
        let old = {
            let mut parser = info.parser.borrow_mut();
            parser
                .as_mut()
                .map(|parser| parser.tokenizer().open_insertion())
        };
        info.writing.set(info.writing.get() + 1);
        let end = {
            let mut parser = info.parser.borrow_mut();
            let end = parser.as_mut().map(|parser| parser.tokenizer().line());
            end.unwrap_or(1)
        };
        let count = crate::form::own_text(node).matches('\n').count();
        info.script_line
            .set(end.saturating_sub(count as u32).max(1));
        self.trust_parsed_script(node);
        self.prepare_script(node);
        info.writing.set(info.writing.get() - 1);
        if let (Some(old), Some(parser)) = (old, &mut *info.parser.borrow_mut()) {
            parser.tokenizer().close_insertion(old);
        }
    }

    /// Writes into the source of a document where its parser is.
    pub fn write_source(&self, document: NodeRef, text: &str) {
        let info = info(document).expect("the document has data");
        if let Some(parser) = &mut *info.parser.borrow_mut() {
            if info.writing.get() > 0 {
                parser.tokenizer().write(text);
            } else {
                parser.feed(text);
            }
        }
        self.parse_on(document);
    }

    /// Empties a document to be written anew by a program of the document
    /// `from`.
    pub fn open_document(&self, document: NodeRef, from: Option<NodeRef>) {
        let info = info(document).expect("the document has data");
        let is_reading = info.parser.borrow().is_some() || info.xml.borrow().is_some();
        if (is_reading && info.writing.get() > 0) || info.no_write.get() > 0 {
            return;
        }
        let global = info.global.get();
        if let Some(global) = global {
            self.stop_visit(global);
        }
        self.forget_source(document);
        for node in crate::node::with_shadows(document) {
            if let Some(wrapper) = node.wrapper.get() {
                event::forget_listeners(unsafe { Gc::from_ptr(wrapper.as_ptr().cast()) });
            }
        }
        if let Some(global) = global {
            event::forget_listeners(global);
        }
        self.replace_all(document, None);
        if let Some(from) = from.filter(|from| *from != document)
            && global.is_some()
            && let Some(from) = crate::document::info(from)
        {
            let url = from.url.borrow().without_fragment();
            *info.url.borrow_mut() = url;
        }
        crate::document::document_of(document)
            .quirks
            .set(dom::Quirks::No);
        info.is_open.set(true);
        self.start_parser(document);
        self.set_ready(document, Ready::Loading);
    }

    /// Forgets the source of a document and the scripts it waits for.
    fn forget_source(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        info.parser.borrow_mut().take();
        info.xml.borrow_mut().take();
        info.blocking.borrow_mut().take();
        info.deferred.borrow_mut().clear();
        info.held_script.set(None);
        info.is_blocked.set(false);
        info.is_loaded.set(false);
        info.blockers.set(0);
    }

    /// Ends what was written into a document.
    pub fn close_document(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        if info.is_open.get() && info.writing.get() == 0 && info.parser.borrow().is_some() {
            self.end_source(document);
        }
    }

    /// Follows the end of the source.
    fn end_parsing(&self, document: NodeRef) {
        if let Some(info) = info(document) {
            let url = info.url.borrow().clone();
            self.find_target(document, &url);
        }
        self.set_ready(document, Ready::Interactive);
        self.run_deferred(document);
    }

    /// Runs the next deferred script, or tells the document that all ran.
    fn run_deferred(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        if info.sheets_waiting.get() > 0 && !info.deferred.borrow().is_empty() {
            return;
        }
        loop {
            let ready = {
                let deferred = info.deferred.borrow();
                match deferred.first() {
                    Some(next) => !matches!(*next.source.borrow(), Source::Waiting),
                    None => break,
                }
            };
            if !ready {
                return;
            }
            let next = info.deferred.borrow_mut().remove(0);
            self.run_pending(&next);
        }
        if info.is_loaded.replace(true) {
            return;
        }
        if let Some(body) = crate::document::body_of(document) {
            event::note_body(self, body);
        }
        self.queue_task(vec![document.erase()], |web, held| {
            let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.note_moment(document, Moment::ReadStart);
            event::fire_at(web, document, "DOMContentLoaded", event::flag::BUBBLES);
            web.note_moment(document, Moment::ReadEnd);
            if let Some(global) = web.global_for(document) {
                crate::service::container::document_read(web, global);
                web.tell(|watcher| watcher.became(web, global, Ready::Interactive));
            }
            web.finish_load(document);
        });
    }

    /// Asks for a script that does not run because the source ended inside of
    /// it, as browsers do that look ahead for what a page needs.
    fn warm_script(&self, document: NodeRef, node: NodeRef) {
        let src = crate::form::attribute(node, name::src).filter(|src| !src.is_empty());
        let url = src.and_then(|src| Url::parse(&src, Some(&self.base_url(document))));
        let is_module = kind_of(node) == Some(Kind::Module);
        let Some(url) = url.filter(|_| self.device.get().has_scripts) else {
            return;
        };
        let mut request = self.script_request(node, url);
        if is_module && request.mode != Mode::Cors {
            request = request.shared_with(Some(""));
        }
        self.fetch(request, Vec::new(), |_, _, _| {});
    }

    /// Decides when a script runs and loads it if needed.
    pub fn prepare_script(&self, node: NodeRef) {
        let own = self.info(node);
        if own.is_started.get() || !is_connected(node) || !self.device.get().has_scripts {
            return;
        }
        let document = node.owner();
        let Some(global) = self.global_for(document) else {
            return;
        };
        if !self.device.get().has_scripts {
            return;
        }
        let element = node.as_element().expect("scripts are elements");
        let was_parsed = own.is_parsed.get();
        let text = crate::form::own_text(node);
        let src = if node.is_html(name::script) {
            element.attribute(name::src)
        } else {
            let linked = element.attribute_ns(dom::Namespace::XLink, name::href);
            element.attribute(name::href).or(linked)
        };
        let src = src.map(|src| src.to_string());
        let is_inline = src.is_none();
        let is_checked = is_inline && (!text.is_empty() || own.script_text.borrow().is_some());
        let text = if is_checked {
            let Some(text) = self.script_text_to_run(node, text) else {
                own.is_started.set(true);
                return;
            };
            text
        } else {
            text
        };
        if is_inline && text.is_empty() {
            own.is_parsed.set(false);
            return;
        }
        let Some(kind) = kind_of(node) else {
            own.is_parsed.set(false);
            return;
        };
        own.is_started.set(true);
        if kind == Kind::Classic && element.has_attribute(name::nomodule) {
            return;
        }
        if !self.may_script(document) {
            return;
        }
        if src.is_none() {
            let nonce = crate::form::attribute(node, name::nonce).unwrap_or_default();
            let wanted = Use::Inline {
                kind: Inline::Script,
                nonce: &nonce,
                text: &text,
            };
            if !self.allows(document, Some(node), wanted) {
                return;
            }
        }
        let (is_async, is_deferred) = (
            element.has_attribute(name::async_) || (!was_parsed && !own.is_ordered.get()),
            element.has_attribute(name::defer),
        );
        let has_src = src.is_some();
        let turn = if !has_src && kind == Kind::Classic {
            None
        } else if is_async {
            Some(Turn::Soon)
        } else if !was_parsed {
            Some(Turn::Ordered)
        } else if is_deferred || kind == Kind::Module {
            Some(Turn::Deferred)
        } else {
            Some(Turn::Blocking)
        };
        if kind == Kind::ImportMap {
            if !has_src {
                self.add_import_map(global, &text);
            }
            return;
        }
        let base = self.base_url(document);
        let Some(turn) = turn else {
            let line = info(document).map_or(1, |info| info.script_line.replace(0).max(1));
            let name = info(document)
                .map(|info| info.url.borrow().to_string())
                .unwrap_or_default();
            self.run_classic(node, &text, &name, line);
            return;
        };
        let url = match src {
            None => {
                self.queue_pending(node, turn);
                let realm = self.realm_of_window(global);
                let name = base.to_string();
                let mark = crate::form::attribute(node, name::nonce).unwrap_or_default();
                let parsed = self.in_realm(realm, || {
                    self.marked(&mark, || self.parse_module(text.as_bytes(), &name, 1))
                });
                self.module_parsed(node, parsed);
                return;
            }
            Some(src) => {
                let url = Url::parse(&src, Some(&base)).filter(|_| !src.is_empty());
                let Some(url) = url else {
                    self.queue_task(vec![node.erase()], |web, held| {
                        let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                        event::fire_at(web, node, "error", 0);
                    });
                    return;
                };
                url
            }
        };
        let is_blocking = matches!(turn, Turn::Blocking);
        self.queue_pending(node, turn);
        if kind == Kind::Module {
            self.load_module_script(node, global, url);
            return;
        }
        let fallback = element
            .attribute(name::charset)
            .and_then(|label| Encoding::for_label(&label))
            .unwrap_or(Encoding::UTF_8);
        let mut request = self.script_request(node, url);
        request.is_blocking = self.holds_picture(node, is_blocking);
        let integrity = crate::form::attribute(node, name::integrity).unwrap_or_default();
        self.fetch(request, vec![node.erase()], move |web, held, outcome| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let source = match outcome {
                Ok(response)
                    if response.is_ok()
                        && !is_barred(&response)
                        && crate::integrity::is_intact(&integrity, &response.body) =>
                {
                    let kind = response.mime();
                    let named = kind.as_ref().and_then(|kind| kind.parameter("charset"));
                    let named = named.and_then(Encoding::for_label);
                    let text = encoding::decode(&response.body, named.unwrap_or(fallback));
                    Source::Classic(Rc::new(text), response.url.to_string())
                }
                _ => Source::Missing,
            };
            web.script_arrived(node, source);
        });
    }

    /// Returns the request for the script of an element.
    fn script_request(&self, node: NodeRef, url: Url) -> Request {
        let request = self.request(node.owner(), url, "script");
        let request = request.made_by("script");
        let shared = crate::form::attribute(node, name::crossorigin);
        let mut request = request.shared_with(shared.as_deref());
        let policy = crate::form::attribute(node, name::referrerpolicy);
        if let Some(policy) = policy.map(|policy| policy.to_ascii_lowercase())
            && crate::fetching::is_policy(&policy)
        {
            request.policy = policy;
        }
        self.guard(&mut request, node.owner(), Some(node));
        request
    }

    /// Notes a script that is being loaded.
    fn queue_pending(&self, node: NodeRef, turn: Turn) {
        let document = node.owner();
        let info = info(document).expect("the document has data");
        let pending = Pending {
            node,
            source: RefCell::new(Source::Waiting),
        };
        match turn {
            Turn::Blocking => {
                info.is_blocked.set(true);
                *info.blocking.borrow_mut() = Some(pending);
            }
            Turn::Deferred => info.deferred.borrow_mut().push(pending),
            Turn::Ordered => {
                self.hold_load(document);
                info.ordered.borrow_mut().push(pending);
            }
            Turn::Soon => {
                self.hold_load(document);
                info.soon.borrow_mut().push(pending);
            }
        }
    }

    /// Runs scripts whose turn has come once one was loaded.
    pub fn script_arrived(&self, node: NodeRef, source: Source) {
        let document = node.owner();
        let info = info(document).expect("the document has data");
        let is_mine = |pending: &Pending| pending.node == node;
        let is_blocking = info.blocking.borrow().as_ref().is_some_and(is_mine);
        if is_blocking && info.sheets_waiting.get() > 0 {
            if let Some(pending) = &*info.blocking.borrow() {
                *pending.source.borrow_mut() = source;
            }
            return;
        }
        if is_blocking {
            let pending = info.blocking.borrow_mut().take().expect("it is there");
            *pending.source.borrow_mut() = source;
            info.is_blocked.set(false);
            info.writing.set(info.writing.get() + 1);
            let old = {
                let mut parser = info.parser.borrow_mut();
                parser
                    .as_mut()
                    .map(|parser| parser.tokenizer().open_insertion())
            };
            self.run_pending(&pending);
            info.writing.set(info.writing.get() - 1);
            if let (Some(old), Some(parser)) = (old, &mut *info.parser.borrow_mut()) {
                parser.tokenizer().close_insertion(old);
            }
            self.checkpoint();
            self.parse_on(document);
            return;
        }
        let at = info.soon.borrow().iter().position(is_mine);
        if let Some(at) = at {
            let pending = info.soon.borrow_mut().remove(at);
            *pending.source.borrow_mut() = source;
            self.run_pending(&pending);
            self.release_load(document);
            return;
        }
        for list in [&info.deferred, &info.ordered] {
            for pending in list.borrow().iter().filter(|pending| is_mine(pending)) {
                *pending.source.borrow_mut() = source.clone();
            }
        }
        loop {
            let is_there = info
                .ordered
                .borrow()
                .first()
                .is_some_and(|first| !matches!(*first.source.borrow(), Source::Waiting));
            if !is_there {
                break;
            }
            let next = info.ordered.borrow_mut().remove(0);
            self.run_pending(&next);
            self.release_load(document);
        }
        if info.parser.borrow().is_none()
            && info.xml.borrow().is_none()
            && info.ready.get() == Ready::Interactive
        {
            self.run_deferred(document);
        }
    }

    /// Runs a script that was loaded and tells its element.
    fn run_pending(&self, pending: &Pending) {
        let node = pending.node;
        let source = pending.source.borrow().clone();
        match source {
            Source::Classic(text, url) => {
                self.run_classic(node, &text, &url, 1);
                self.fire_load_of_external(node);
            }
            Source::Module(module) => {
                self.run_module(node, module);
                self.fire_load_of_external(node);
            }
            Source::Failed(held) => {
                let realm = self.realm_for(node);
                self.in_realm(realm, || {
                    if let Ok(error) = self.get(held, self.key("0")) {
                        crate::error::report(self, error);
                    }
                });
                self.fire_load_of_external(node);
            }
            Source::Missing | Source::Waiting => {
                event::fire_at(self, node, "error", 0);
            }
        }
    }

    /// Fires `load` at a script element whose script came from elsewhere;
    /// scripts written in the element have no such event.
    fn fire_load_of_external(&self, node: NodeRef) {
        if crate::form::attribute(node, name::src).is_some() {
            event::fire_at(self, node, "load", 0);
        }
    }

    /// Runs a plain script of an element.
    fn run_classic(&self, node: NodeRef, text: &str, url: &str, line: u32) {
        let document = node.owner();
        let Some(global) = self.global_for(document) else {
            return;
        };
        let info = info(document).expect("the document has data");
        let shown = Some(node).filter(|node| crate::node::root(*node).as_shadow().is_none());
        let before = info.current_script.replace(shown);
        let realm = self.realm_of_window(global);
        let mark = crate::form::attribute(node, name::nonce).unwrap_or_default();
        self.enter(realm, || {
            self.marked(&mark, || self.run_script_at(text.as_bytes(), url, line))
        });
        info.current_script.set(before);
    }

    /// Runs a module of an element.
    fn run_module(&self, node: NodeRef, module: Gc<Module>) {
        let Some(global) = self.global_for(node.owner()) else {
            return;
        };
        let realm = self.realm_of_window(global);
        let info = info(node.owner()).expect("the document has data");
        info.no_write.set(info.no_write.get() + 1);
        self.enter(realm, || {
            self.link(module)?;
            let promise = self.evaluate(module);
            self.report_rejection(promise);
            Ok(())
        });
        info.no_write.set(info.no_write.get() - 1);
    }

    /// Reports what a module promise is rejected with, at once if it already
    /// was, as an exception of a script.
    fn report_rejection(&self, promise: Obj) {
        let Some(data) = promise.data::<PromiseData>() else {
            return;
        };
        if data.state() == PromiseState::Rejected {
            data.set_handled();
            return crate::error::report(self, data.result());
        }
        let failed = self.new_native(
            self.key(""),
            1,
            |vm, args| {
                crate::error::report(Web::of(vm), args.get(0));
                Ok(Value::UNDEFINED)
            },
            Vec::new(),
        );
        self.then(promise, Value::UNDEFINED, failed.into());
    }

    /// Reports whether an error says that a module could not be fetched.
    fn is_fetch_failure(&self, error: Value) -> bool {
        let message = error
            .as_object()
            .and_then(|error| self.get(error, self.key("message")).ok());
        message
            .and_then(|message| self.to_str(message).ok())
            .is_some_and(|message| message.to_string().starts_with("Failed to fetch"))
    }

    /// Follows a module of an element that was read: loads what it needs.
    fn module_parsed(&self, node: NodeRef, parsed: Result<Gc<Module>>) {
        let module = match parsed {
            Ok(module) => module,
            Err(_) => {
                let error = self.take_exception();
                let realm = self.realm_for(node);
                let held = self.in_realm(realm, || self.new_array(&[error]));
                self.queue_task(vec![node.erase(), held.erase()], |web, held| {
                    let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                    let error: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                    web.script_arrived(node, Source::Failed(error));
                });
                return;
            }
        };
        let realm = self.realm_for(node);
        self.in_realm(realm, || {
            let loaded = self.load_requests(module);
            let holder = self.wrap(node);
            let captures = vec![holder, Value::cell(module)];
            let done = self.new_native(
                self.key(""),
                0,
                |vm, args| {
                    let web = Web::of(vm);
                    if let Some(node) = web.as_node(args.capture(0)) {
                        let module = unsafe { args.capture(1).cast::<Module>() };
                        web.queue_task(vec![node.erase(), module.erase()], |web, held| {
                            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                            let module = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                            web.script_arrived(node, Source::Module(module));
                        });
                    }
                    Ok(Value::UNDEFINED)
                },
                captures.clone(),
            );
            let failed = self.new_native(
                self.key(""),
                1,
                |vm, args| {
                    let web = Web::of(vm);
                    if let Some(node) = web.as_node(args.capture(0)) {
                        let error = args.get(0);
                        if web.is_fetch_failure(error) {
                            web.queue_task(vec![node.erase()], |web, held| {
                                let node: NodeRef =
                                    unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                                web.script_arrived(node, Source::Missing);
                            });
                        } else {
                            let held = web.new_array(&[error]);
                            web.queue_task(vec![node.erase(), held.erase()], |web, held| {
                                let node: NodeRef =
                                    unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                                let error: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                                web.script_arrived(node, Source::Failed(error));
                            });
                        }
                    }
                    Ok(Value::UNDEFINED)
                },
                captures,
            );
            self.then(loaded, done.into(), failed.into());
        });
        self.checkpoint();
    }

    /// Loads the module of an element.
    fn load_module_script(&self, node: NodeRef, global: Obj, url: Url) {
        let key = (global.as_ptr() as usize, String::new(), url.to_string());
        let known = self.roots.modules.borrow().get(&key).copied();
        if let Some(module) = known {
            return self.module_parsed(node, Ok(module));
        }
        let mut request = self.script_request(node, url);
        request.is_blocking = self.holds_picture(node, false);
        if request.mode != Mode::Cors {
            request = request.shared_with(Some(""));
        }
        self.fetch_shared(
            request,
            vec![node.erase(), global.erase()],
            move |web, held, outcome| {
                let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let global: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                let known = web.roots.modules.borrow().get(&key).copied();
                if let Some(module) = known {
                    return web.module_parsed(node, Ok(module));
                }
                let integrity = crate::form::attribute(node, name::integrity).unwrap_or_default();
                let response = match outcome {
                    Ok(response)
                        if response.is_ok()
                            && is_script_response(&response)
                            && crate::integrity::is_intact(&integrity, &response.body) =>
                    {
                        response
                    }
                    _ => return web.script_arrived(node, Source::Missing),
                };
                let text = encoding::decode(&response.body, Encoding::UTF_8);
                let realm = web.realm_of_window(global);
                let name = response.url.to_string();
                let mark = crate::form::attribute(node, name::nonce).unwrap_or_default();
                let parsed = web.in_realm(realm, || {
                    web.marked(&mark, || web.parse_module(text.as_bytes(), &name, 1))
                });
                if let Ok(module) = parsed {
                    web.roots.modules.borrow_mut().insert(key, module);
                }
                web.module_parsed(node, parsed);
            },
        );
    }

    /// Calls functions once a promise is settled.
    pub fn then(&self, promise: Obj, done: Value, failed: Value) {
        if let Some(data) = promise.data::<PromiseData>() {
            data.set_handled();
        }
        let key = self.key("then");
        let method = self.get(self.proto(js::vm::Proto::Promise), key);
        if let Ok(method) = method {
            let result = self.call(method, promise.into(), &[done, failed]);
            if result.is_err() {
                self.take_exception();
            }
        }
    }

    /// Adds the names of an import map to a window.
    fn add_import_map(&self, global: Obj, text: &str) {
        let scope = self.scope_of(global).expect("the object is a window");
        let base = self.base_url(scope.window().document());
        match ImportMap::parse(text, &base) {
            Ok(map) => self
                .import_maps
                .borrow_mut()
                .push((global.as_ptr() as usize, map)),
            Err(message) => {
                let realm = scope.realm();
                self.enter(realm, || -> Result<()> {
                    Err(self.fail(js::vm::ErrorKind::Type, &message))
                });
            }
        }
    }

    /// Returns the address a module is asked for by.
    fn resolve_module(&self, referrer: &str, specifier: &str) -> Option<Url> {
        let base = Url::parse(referrer, None);
        let is_relative = ["/", "./", "../"]
            .iter()
            .any(|start| specifier.starts_with(start));
        let as_url = if is_relative {
            Url::parse(specifier, base.as_ref())
        } else {
            Url::parse(specifier, None)
        };
        let name = as_url
            .as_ref()
            .map_or_else(|| specifier.to_owned(), Url::to_string);
        let global = self.realm().global.as_ptr() as usize;
        let maps = self.import_maps.borrow();
        for (_, map) in maps.iter().filter(|(known, _)| *known == global) {
            if let Some(found) = map.find(referrer, &name) {
                return found.clone();
            }
        }
        as_url
    }
}

/// Names of modules and the addresses they stand for.
type Names = Vec<(String, Option<Url>)>;

/// An import map.
pub struct ImportMap {
    /// Names that hold everywhere.
    imports: Names,
    /// Names that hold for modules below an address.
    scopes: Vec<(String, Names)>,
}

impl ImportMap {
    /// Reads a map.
    fn parse(text: &str, base: &Url) -> std::result::Result<ImportMap, String> {
        let value =
            Json::parse(text).map_err(|error| format!("Failed to parse import map: {error}"))?;
        if !matches!(value, Json::Object(_)) {
            return Err(
                "Failed to parse import map: top-level value needs to be a JSON object.".to_owned(),
            );
        }
        let read = |value: &Json| -> std::result::Result<Names, String> {
            if value.is_null() {
                return Ok(Vec::new());
            }
            let Json::Object(entries) = value else {
                return Err(
                    "Failed to parse import map: \"imports\" top-level key must be a JSON object."
                        .to_owned(),
                );
            };
            let mut names: Names = Vec::new();
            for (key, target) in entries {
                if key.is_empty() {
                    continue;
                }
                let is_relative = ["/", "./", "../"]
                    .iter()
                    .any(|start| key.starts_with(start));
                let name = Url::parse(key, is_relative.then_some(base));
                let name = name.map_or_else(|| key.to_string(), |url| url.to_string());
                let target = target.as_str().and_then(|target| {
                    let is_relative = ["/", "./", "../"]
                        .iter()
                        .any(|start| target.starts_with(start));
                    Url::parse(target, is_relative.then_some(base))
                });
                let target =
                    target.filter(|url| !key.ends_with('/') || url.to_string().ends_with('/'));
                names.push((name, target));
            }
            names.sort_by(|a, b| b.0.cmp(&a.0));
            Ok(names)
        };
        let imports = read(value.get("imports"))?;
        let mut scopes = Vec::new();
        let entries = value.get("scopes");
        if !entries.is_null() {
            let Json::Object(entries) = entries else {
                return Err(
                    "Failed to parse import map: \"scopes\" top-level key must be a JSON object."
                        .to_owned(),
                );
            };
            for (prefix, names) in entries {
                if let Some(url) = Url::parse(prefix, Some(base)) {
                    scopes.push((url.to_string(), read(names)?));
                }
            }
        }
        scopes.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(ImportMap { imports, scopes })
    }

    /// Returns the address a name stands for. The inner option is empty for
    /// names that must not be used.
    fn find(&self, referrer: &str, name: &str) -> Option<Option<Url>> {
        let fitting = self.scopes.iter().filter(|(prefix, _)| {
            prefix == referrer || (prefix.ends_with('/') && referrer.starts_with(prefix.as_str()))
        });
        for names in fitting.map(|(_, names)| names).chain([&self.imports]) {
            for (known, target) in names {
                if known == name {
                    return Some(target.clone());
                }
                if known.ends_with('/')
                    && let Some(rest) = name.strip_prefix(known.as_str())
                {
                    return Some(
                        target
                            .as_ref()
                            .and_then(|target| Url::parse(rest, Some(target))),
                    );
                }
            }
        }
        None
    }
}

/// Loads modules for the engine.
pub struct Modules;

impl Host for Modules {
    fn code_of(&self, _: &Vm, value: Value) -> Option<Value> {
        crate::trusted::script_of(value)
    }

    fn check_compile(&self, vm: &Vm, text: Value, is_trusted: bool, sink: &str) -> Result<()> {
        Web::of(vm).vet_code(text, is_trusted, sink)
    }

    fn load(
        &self,
        vm: &Vm,
        referrer: &js::code::Script,
        specifier: JsStr,
        attributes: &[(JsStr, JsStr)],
        ticket: u32,
    ) {
        let web = Web::of(vm);
        let wanted = specifier.to_string();
        let fail = |message: &str| {
            let error = web.new_error(js::vm::ErrorKind::Type, message);
            web.finish_load_module(ticket, Err(error.into()));
        };
        let kind = attributes.iter().find(|(name, _)| name.is("type"));
        let kind = kind.map_or_else(String::new, |(_, kind)| kind.to_string());
        if !["", "json", "css", "text"].contains(&kind.as_str()) {
            return fail(&format!("\"{kind}\" is not a valid module type."));
        }
        let mark = referrer.mark.clone();
        let referrer = if Url::parse(&referrer.name, None).is_some() {
            referrer.name.clone()
        } else {
            web.base_url(web.document()).to_string()
        };
        let Some(url) = web.resolve_module(&referrer, &wanted) else {
            return fail(&format!(
                "Failed to resolve module specifier \"{wanted}\". Relative references must start with either \"/\", \"./\", or \"../\"."
            ));
        };
        let global = web.realm().global;
        let in_window = web
            .scope_of(global)
            .is_some_and(|scope| scope.window.is_some());
        if kind == "css" && !in_window {
            return fail("\"css\" is not a valid module type here.");
        }
        let key = (global.as_ptr() as usize, kind.clone(), url.to_string());
        if let Some(known) = web.roots.modules.borrow().get(&key) {
            let known = *known;
            return web.finish_load_module(ticket, Ok(known));
        }
        let name = url.to_string();
        let document = web.document();
        let destination = match kind.as_str() {
            "json" => "json",
            "css" => "style",
            "text" => "text",
            _ => "script",
        };
        let request = web.request(document, url, destination);
        let mut request = request.made_by("script");
        web.guard_as(&mut request, document, None, &mark);
        web.fetch_shared(
            request.shared_with(Some("")),
            vec![global.erase()],
            move |web, held, outcome| {
                let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let realm = web.realm_of_window(global);
                web.in_realm(realm, || {
                    if let Some(known) = web.roots.modules.borrow().get(&key).copied() {
                        return web.finish_load_module(ticket, Ok(known));
                    }
                    let response = match outcome {
                        Ok(response)
                            if response.is_ok()
                                && match kind.as_str() {
                                    "json" => response.mime().is_some_and(|mime| mime.is_json()),
                                    "text" => true,
                                    "css" => response
                                        .mime()
                                        .is_some_and(|mime| mime.essence == "text/css"),
                                    _ => is_script_response(&response),
                                } =>
                        {
                            response
                        }
                        _ => {
                            let message =
                                format!("Failed to fetch dynamically imported module: {name}");
                            let error = web.new_error(js::vm::ErrorKind::Type, &message);
                            return web.finish_load_module(ticket, Err(error.into()));
                        }
                    };
                    let bytes = response.body.strip_prefix(b"\xEF\xBB\xBF");
                    let text = String::from_utf8_lossy(bytes.unwrap_or(&response.body));
                    let parsed = match kind.as_str() {
                        "json" => web
                            .parse_json(&text)
                            .map(|value| web.new_value_module(value)),
                        "css" => web
                            .new_sheet(&text)
                            .map(|value| web.new_value_module(value)),
                        "text" => Ok(web.new_value_module(web.text(&text))),
                        _ => web.marked(&mark, || {
                            web.parse_module(text.as_bytes(), &response.url.to_string(), 1)
                        }),
                    };
                    match parsed {
                        Ok(module) => {
                            web.roots.modules.borrow_mut().insert(key, module);
                            web.finish_load_module(ticket, Ok(module));
                        }
                        Err(_) => {
                            let error = web.take_exception();
                            web.finish_load_module(ticket, Err(error));
                        }
                    }
                });
            },
        );
    }

    fn fill_meta(&self, vm: &Vm, script: &js::code::Script, meta: Obj) {
        let web = Web::of(vm);
        let all = js::shape::Attributes::ALL;
        web.put(meta, web.key("url"), web.text(&script.name), all);
        let resolve = web.new_native(
            web.key("resolve"),
            1,
            |vm, args| {
                let web = Web::of(vm);
                let wanted = web.to_str(args.get(0))?.to_string();
                let referrer = web.string(args.capture(0));
                match web.resolve_module(&referrer, &wanted) {
                    Some(url) => Ok(web.text(&url.to_string())),
                    None => {
                        let message = format!("Failed to resolve module specifier '{wanted}'");
                        Err(web.fail(js::vm::ErrorKind::Type, &message))
                    }
                }
            },
            vec![web.text(&script.name)],
        );
        web.put(meta, web.key("resolve"), resolve.into(), all);
    }
}

impl Web {
    /// Hands a module to the engine.
    fn finish_load_module(&self, ticket: u32, result: std::result::Result<Gc<Module>, Value>) {
        Vm::finish_load(self, ticket, result);
    }

    /// Reads JSON as a value of the page.
    ///
    /// # Errors
    ///
    /// Fails when the text is not valid.
    pub fn parse_json(&self, text: &str) -> Result {
        let object = self.get(self.realm().global, self.key("JSON"))?;
        let parse = self.get_value(object, self.key("parse"))?;
        self.call(parse, object, &[self.text(text)])
    }

    /// Makes a constructed style sheet of a text, as a CSS module has one.
    ///
    /// # Errors
    ///
    /// Fails when the realm has no constructed style sheets.
    fn new_sheet(&self, text: &str) -> Result {
        let class = self.get(self.realm().global, self.key("CSSStyleSheet"))?;
        let sheet = self.construct(class, &[], class)?;
        let object = self.to_object(sheet)?;
        let replace = self.get(object, self.key("replaceSync"))?;
        self.call(replace, sheet, &[self.text(text)])?;
        Ok(sheet)
    }
}

/// Compiles the text of a handler in an attribute. Returns `null` if it is not
/// valid.
pub fn compile_handler(
    web: &Web,
    node: NodeRef,
    name: &str,
    source: &str,
    for_window: bool,
) -> Value {
    let Some(global) = web.global_for(node.owner()) else {
        return Value::NULL;
    };
    let wanted = Use::Inline {
        kind: Inline::Handler,
        nonce: "",
        text: source,
    };
    if !web.may_script(node.owner()) || !web.allows(node.owner(), Some(node), wanted) {
        return Value::NULL;
    }
    let params = if name == "onerror" && for_window {
        "event, source, lineno, colno, error"
    } else {
        "event"
    };
    let realm = web.realm_of_window(global);
    web.in_realm(realm, || {
        let made = web.compile_function(name, params, source);
        let scopes: Vec<Value> = if for_window {
            Vec::new()
        } else {
            let form = crate::form::owner_of(node);
            let around = [Some(node.owner()), form, Some(node)];
            around
                .into_iter()
                .flatten()
                .map(|node| web.wrap(node))
                .collect()
        };
        match made.and_then(|make| web.call(make, Value::UNDEFINED, &scopes)) {
            Ok(function) => function,
            Err(_) => {
                let error = web.take_exception();
                crate::error::report(web, error);
                Value::NULL
            }
        }
    })
}

impl Web {
    /// Compiles a function that is given the objects whose properties the body
    /// sees and returns the function of a handler.
    fn compile_function(&self, name: &str, params: &str, body: &str) -> Result {
        let units: Vec<u16> = body.encode_utf16().collect();
        let given: Vec<u16> = params.encode_utf16().collect();
        self.check_code(
            "function",
            js::string::Chars::Wide(&given),
            js::string::Chars::Wide(&units),
        )?;
        let source = format!(
            "function(...s){{with(s[0]||{{}})with(s.length>2?s[1]:{{}})with(s[s.length-1]||{{}}){{return function {name}({params}) {{\n{body}\n}}}}}}"
        );
        self.new_function_from(source.as_bytes())
    }
}
