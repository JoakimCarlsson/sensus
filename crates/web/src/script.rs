//! Loading documents and running their scripts.

use crate::csp::{Inline, Use, nonce_of};
use crate::document::{Moment, Ready, info};
use crate::event;
use crate::fetching::{Mode, Outcome, Request, Tainting};
use crate::node::is_connected;
use crate::web::Web;
use dom::{NodeRef, name};
use encoding::Encoding;
use gc::{AnyGc, Gc, Marker, Trace};
use html::{Parser, Step};
use js::PromiseData;
use js::code::Mark;
use js::object::Obj;
use js::string::JsStr;
use js::value::{Result, Value};
use js::vm::{Host, Module, Vm};
use json::Json;
use std::cell::RefCell;
use std::rc::Rc;
use url::Url;

/// A plain script.
pub struct Classic {
    /// Its text.
    text: String,
    /// Its address.
    name: String,
    /// The line it starts at.
    line: u32,
    /// The address names of modules start from, if not its own.
    base: Option<String>,
    /// Whether nobody may learn how it fails, since it belongs to a stranger.
    is_hidden: bool,
}

/// What a script consists of.
#[derive(Clone)]
pub enum Source {
    /// It is still being loaded.
    Waiting,
    /// A plain script.
    Classic(Rc<Classic>),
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
    is_other || forbids_sniffing(response) && !kind.is_some_and(|mime| mime.is_script())
}

/// Reports whether a server says that nobody may guess what something is.
pub(crate) fn forbids_sniffing(response: &crate::fetching::Response) -> bool {
    let options = response.all("x-content-type-options").next();
    options
        .and_then(|options| options.split(',').next())
        .map(|option| option.trim_matches([' ', '\t']))
        .is_some_and(|option| option.eq_ignore_ascii_case("nosniff"))
}

/// Returns the text of a module or the script of a worker, which is always
/// UTF-8.
pub fn module_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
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
/// Reports whether the `for` and `event` attributes of an element, if it has
/// both, let its plain script run: only for the load of the window.
fn is_for_load(element: &dom::Element) -> bool {
    let (Some(target), Some(event)) = (
        element.attribute(name::for_),
        element.attribute(name::event),
    ) else {
        return true;
    };
    let is_one_of = |value: &str, names: &[&str]| {
        let value = value.trim_matches(|at: char| at.is_ascii_whitespace());
        names.iter().any(|name| value.eq_ignore_ascii_case(name))
    };
    is_one_of(&target.to_string(), &["window"])
        && is_one_of(&event.to_string(), &["onload", "onload()"])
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
        (None, _) if element.namespace == dom::Namespace::Svg => "text/javascript".to_owned(),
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

/// A window, the kind of a module and its address.
type ModuleKey = (usize, String, String);

/// A module, or the error it cannot be read with.
type Read = std::result::Result<Gc<Module>, Value>;

/// A module as another one asks for it.
struct Wanted {
    /// The address.
    url: Url,
    /// Its kind, or nothing for a script.
    kind: String,
    /// The address that the name started from.
    base: String,
}

/// Returns what the attributes of an element say about its script and the
/// modules that asks for.
fn mark_of(node: NodeRef) -> Mark {
    let read = |name| crate::form::attribute(node, name).unwrap_or_default();
    let policy = read(name::referrerpolicy).to_ascii_lowercase();
    Mark {
        nonce: nonce_of(node),
        policy: match crate::fetching::is_policy(&policy) {
            true => policy,
            false => String::new(),
        },
        sends_all: read(name::crossorigin).eq_ignore_ascii_case("use-credentials"),
        base: None,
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
            shadow_roots: info.global.get().is_some() || info.takes_shadows.get(),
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
                self.ask_ahead(document);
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
                Step::Remove => self.take_parsed(document),
                Step::Script(node) => {
                    self.info(node).is_parsed.set(true);
                    if self.is_idle() {
                        self.checkpoint();
                    }
                    self.run_parsed(document, node);
                }
                Step::Done => {
                    let parser = info.parser.borrow_mut().take();
                    if let Some(node) = parser.and_then(|parser| parser.unfinished()) {
                        self.warm_script(document, node);
                        self.silence_scripts(node);
                    }
                    info.xml.borrow_mut().take();
                    self.forget_ahead(document);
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

    /// Takes out of a document what its parser puts something else in place
    /// of. Programs that run meanwhile cannot write into it.
    fn take_parsed(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        let removed = match &mut *info.parser.borrow_mut() {
            Some(parser) => parser.take_removed(),
            None => return,
        };
        self.remove_replaced(document, removed);
    }

    /// Takes nodes out that a parser puts something else in place of. Programs
    /// that run meanwhile cannot write into their document or `document`.
    pub(crate) fn remove_replaced(&self, document: NodeRef, nodes: Vec<NodeRef>) {
        let nodes = self.hold(nodes);
        let owner = nodes.first().map(|node| node.owner());
        let mut barred = vec![document];
        barred.extend(owner.filter(|owner| *owner != document));
        let barred: Vec<_> = barred.into_iter().filter_map(info).collect();
        barred
            .iter()
            .for_each(|own| own.bars_write.set(own.bars_write.get() + 1));
        self.with_reactions(|| nodes.iter().for_each(|node| self.remove(*node)));
        barred
            .iter()
            .for_each(|own| own.bars_write.set(own.bars_write.get() - 1));
    }

    /// Does what elements the parser inserted ask for.
    fn follow_parser(&self, document: NodeRef) {
        let info = info(document).expect("the document has data");
        let owned = match &mut *info.parser.borrow_mut() {
            Some(parser) => parser.take_owned(),
            None => Vec::new(),
        };
        crate::form::note_owners(self, owned);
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
                if node.kind() != dom::Kind::Element {
                    continue;
                }
                self.try_upgrade(*node);
                if !is_script(*node) {
                    self.element_connected(*node);
                }
            }
            crate::form::settle_checked(self, &added);
            crate::details::settle_inserted(self, &added);
            self.settle_faces();
        });
        info.is_following.set(false);
        self.settle_expectations(document);
    }

    /// Runs a script the parser of a document found, unless it was moved to
    /// another document.
    fn run_parsed(&self, document: NodeRef, node: NodeRef) {
        if node.owner() != document {
            self.info(node).is_started.set(is_connected(node));
            return;
        }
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
        info.is_blocked.set(false);
        info.is_loaded.set(false);
        info.blockers.set(0);
        info.holders.borrow_mut().clear();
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
            self.run_pending(document, &next);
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
            let own = crate::document::info(document);
            if own.is_some_and(|own| own.url.borrow().fragment().is_some()) {
                web.scroll_to_fragment(document);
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
            let has_text = !crate::form::own_text(node).is_empty();
            let has_src = crate::form::attribute(node, name::src).is_some();
            let will_run = (has_text || has_src) && kind_of(node).is_some();
            own.is_started.set(will_run);
            return;
        };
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
        let is_skipped = element.has_attribute(name::nomodule) || !is_for_load(element);
        if kind == Kind::Classic && is_skipped {
            return;
        }
        if !self.may_script(document) {
            return;
        }
        if src.is_none() {
            let nonce = nonce_of(node);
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
        let line = info(document).map_or(1, |info| info.script_line.replace(0).max(1));
        let Some(turn) = turn else {
            let name = info(document)
                .map(|info| info.url.borrow().to_string())
                .unwrap_or_default();
            let base = base.to_string();
            let script = Classic {
                base: (base != name).then_some(base),
                text,
                name,
                line,
                is_hidden: false,
            };
            let is_waiting = own.flow.get().is_none()
                && info(document).is_some_and(|info| info.sheets_waiting.get() > 0);
            if was_parsed && is_waiting {
                self.queue_pending(node, Turn::Blocking);
                self.script_arrived(node, Source::Classic(Rc::new(script)));
            } else {
                self.run_classic(node, &script);
            }
            return;
        };
        let url = match src {
            None => {
                self.queue_pending(node, turn);
                let realm = self.realm_of_window(global);
                let name = base.to_string();
                let mark = Rc::new(mark_of(node));
                let parsed = self.in_realm(realm, || {
                    self.marked(&mark, || self.read_as_module(&text, &name, line))
                });
                let parsed = parsed.map_err(|_| self.take_exception());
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
            .or_else(|| Encoding::for_label(info(document)?.encoding.get()).map(Encoding::output))
            .unwrap_or(Encoding::UTF_8);
        let mut request = self.script_request(node, url);
        request.is_blocking = self.holds_picture(node, is_blocking);
        let integrity = crate::form::attribute(node, name::integrity).unwrap_or_default();
        let work = move |web: &Web, held: &[AnyGc], outcome: Outcome| {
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
                    let is_hidden = response.tainting == Tainting::Opaque;
                    match web.holds_back(&response, Some(&text)) {
                        true => Source::Missing,
                        false => Source::Classic(Rc::new(Classic {
                            text,
                            name: response.url.to_string(),
                            line: 1,
                            base: is_hidden.then(|| "about:blank".to_owned()),
                            is_hidden,
                        })),
                    }
                }
                _ => Source::Missing,
            };
            web.script_arrived(node, source);
        };
        let held = vec![node.erase()];
        if let Some((held, work)) = self.take_ahead(document, &request, held, Box::new(work)) {
            self.fetch(request, held, work);
        }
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
        self.info(node).prepared_in.set(Some(document));
        if self.holds_picture(node, false) {
            self.hold_frames(node);
        }
        let pending = Pending {
            node,
            source: RefCell::new(Source::Waiting),
        };
        let flow = self.info(node).flow.get();
        if let Some(flow) = flow.filter(|_| matches!(turn, Turn::Blocking | Turn::Deferred)) {
            self.queue_flowing(flow, pending, turn == Turn::Blocking);
            return;
        }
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
        let source = match self.info(node).flow.get() {
            Some(flow) => match self.flowing_arrived(flow, node, source) {
                Some(source) => source,
                None => return,
            },
            None => source,
        };
        let prepared_in = self.info(node).prepared_in.get();
        let document = prepared_in.unwrap_or_else(|| node.owner());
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
            self.run_pending(document, &pending);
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
            self.run_pending(document, &pending);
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
            self.run_pending(document, &next);
            self.release_load(document);
        }
        if info.parser.borrow().is_none()
            && info.xml.borrow().is_none()
            && info.ready.get() == Ready::Interactive
        {
            self.run_deferred(document);
        }
    }

    /// Runs a script that was loaded for the document it was prepared in.
    pub(crate) fn run_prepared(&self, pending: &Pending) {
        let prepared_in = self.info(pending.node).prepared_in.get();
        let document = prepared_in.unwrap_or_else(|| pending.node.owner());
        self.run_pending(document, pending);
    }

    /// Runs a script that was loaded for a document and tells its element,
    /// unless it was moved to another document since.
    fn run_pending(&self, document: NodeRef, pending: &Pending) {
        self.release_frames(document, pending.node);
        let node = pending.node;
        if node.owner() != document {
            return;
        }
        let source = pending.source.borrow().clone();
        match source {
            Source::Classic(script) => {
                let info = info(document).expect("the document has data");
                let silence = u32::from(info.writing.get() == 0);
                info.no_write.set(info.no_write.get() + silence);
                self.run_classic(node, &script);
                info.no_write.set(info.no_write.get() - silence);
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
    fn run_classic(&self, node: NodeRef, script: &Classic) {
        let document = node.owner();
        let Some(global) = self.global_for(document) else {
            return;
        };
        let info = info(document).expect("the document has data");
        let shown = Some(node).filter(|node| crate::node::root(*node).as_shadow().is_none());
        let before = info.current_script.replace(shown);
        let realm = self.realm_of_window(global);
        let mark = Rc::new(Mark {
            base: script.base.clone(),
            ..mark_of(node)
        });
        self.enter(realm, || {
            let text = script.text.as_bytes();
            let result = self.marked(&mark, || {
                self.run_script_at(text, &script.name, script.line)
            });
            if script.is_hidden && result.is_err() {
                crate::error::report_muted(self, self.take_exception());
                return Ok(Value::UNDEFINED);
            }
            result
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

    /// Reports what a module promise is rejected with as an exception of a
    /// script.
    pub fn report_rejection(&self, promise: Obj) {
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

    /// Follows a module of an element that was read, or the error it cannot be
    /// read with: loads what it needs.
    fn module_parsed(&self, node: NodeRef, parsed: Read) {
        let realm = self.realm_for(node);
        self.in_realm(realm, || {
            let holder = self.wrap(node);
            let (loaded, module) = match parsed {
                Ok(module) => (self.load_requests(module), Value::cell(module)),
                Err(error) => (self.rejected(error), Value::UNDEFINED),
            };
            let captures = vec![holder, module];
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

    /// Returns a module that was read before, or the error it could not be read
    /// with.
    fn known_module(&self, key: &ModuleKey) -> Option<Read> {
        if let Some(module) = self.roots.modules.borrow().get(key) {
            return Some(Ok(*module));
        }
        let broken = self.roots.broken_modules.borrow();
        broken.get(key).map(|error| Err(*error))
    }

    /// Keeps a module that was read, or the error it cannot be read with.
    /// Returns either.
    fn keep_module(&self, key: ModuleKey, parsed: Result<Gc<Module>>) -> Read {
        match parsed {
            Ok(module) => {
                self.roots.modules.borrow_mut().insert(key, module);
                Ok(module)
            }
            Err(_) => {
                let error = self.take_exception();
                self.roots.broken_modules.borrow_mut().insert(key, error);
                Err(error)
            }
        }
    }

    /// Reads the module an element asked for in a window, unless that was done
    /// before. Returns nothing if the answer is no script.
    fn read_module(
        &self,
        node: NodeRef,
        global: Obj,
        key: ModuleKey,
        outcome: Outcome,
    ) -> Option<Read> {
        if let Some(known) = self.known_module(&key) {
            return Some(known);
        }
        let integrity = crate::form::attribute(node, name::integrity).unwrap_or_default();
        let response = outcome.ok().filter(|response| {
            response.is_ok()
                && is_script_response(response)
                && crate::integrity::is_intact(&integrity, &response.body)
        })?;
        let mut mark = mark_of(node);
        if let Some(policy) = response.referrer_policy() {
            mark.policy = policy;
        }
        let mark = Rc::new(mark);
        let text = module_text(&response.body);
        let name = response.url.to_string();
        let parsed = self.in_realm(self.realm_of_window(global), || {
            self.marked(&mark, || self.read_as_module(&text, &name, 1))
        });
        Some(self.keep_module(key, parsed))
    }

    /// Loads the module of an element.
    fn load_module_script(&self, node: NodeRef, global: Obj, url: Url) {
        let key = (global.as_ptr() as usize, String::new(), url.to_string());
        if let Some(known) = self.known_module(&key) {
            return self.module_parsed(node, known);
        }
        let mut request = self.script_request(node, url);
        request.is_blocking = self.holds_picture(node, false);
        request.is_module = true;
        if request.mode != Mode::Cors {
            request = request.shared_with(Some(""));
        }
        self.fetch_shared(
            request,
            vec![node.erase(), global.erase()],
            move |web, held, outcome| {
                let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let global: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                match web.read_module(node, global, key, outcome) {
                    Some(parsed) => web.module_parsed(node, parsed),
                    None => web.script_arrived(node, Source::Missing),
                }
            },
        );
    }

    /// Loads the module a `link` element says will be needed soon.
    pub fn preload_module(&self, node: NodeRef, mut request: Request) {
        let Some(global) = self.global_for(node.owner()) else {
            return;
        };
        let key = (
            global.as_ptr() as usize,
            String::new(),
            request.url.to_string(),
        );
        request.is_module = true;
        self.fetch_shared(
            request,
            vec![node.erase(), global.erase()],
            move |web, held, outcome| {
                let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let global: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                let is_there = web.read_module(node, global, key, outcome).is_some();
                event::fire_at(web, node, if is_there { "load" } else { "error" }, 0);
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
        let fail = |message: &str| {
            let error = web.new_error(js::vm::ErrorKind::Type, message);
            web.finish_load_module(ticket, Err(error.into()));
        };
        let wanted = match web.find_module(referrer, &specifier, attributes) {
            Ok(wanted) => wanted,
            Err(message) => return fail(&message),
        };
        let Wanted { url, kind, base } = wanted;
        let mark = referrer.mark.clone();
        let global = web.realm().global;
        let scope = web.scope_of(global);
        let in_window = scope.is_some_and(|scope| scope.window.is_some());
        if !in_window && !web.scope().worker().may_import() {
            return fail("import() is disallowed on ServiceWorkerGlobalScope.");
        }
        let key = (global.as_ptr() as usize, kind.clone(), url.to_string());
        if let Some(known) = web.known_module(&key) {
            return web.finish_load_module(ticket, known);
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
        request.referrer = Url::parse(&base, None);
        request.is_module = true;
        if !mark.policy.is_empty() {
            request.policy.clone_from(&mark.policy);
        }
        web.guard_as(&mut request, document, None, &mark.nonce);
        let shared = if mark.sends_all {
            "use-credentials"
        } else {
            ""
        };
        web.fetch_shared(
            request.shared_with(Some(shared)),
            vec![global.erase()],
            move |web, held, outcome| {
                let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let realm = web.realm_of_window(global);
                web.in_realm(realm, || {
                    if let Some(known) = web.known_module(&key) {
                        return web.finish_load_module(ticket, known);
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
                    let text = module_text(&response.body);
                    let mark = match response.referrer_policy() {
                        Some(policy) => Rc::new(Mark {
                            policy,
                            ..Mark::clone(&mark)
                        }),
                        None => mark,
                    };
                    let parsed = match kind.as_str() {
                        "json" => web
                            .parse_json(&text)
                            .map(|value| web.new_value_module(value)),
                        "css" => web
                            .new_sheet(&text, &response.url)
                            .map(|value| web.new_value_module(value)),
                        "text" => Ok(web.new_value_module(web.text(&text))),
                        _ => web.marked(&mark, || {
                            web.read_as_module(&text, &response.url.to_string(), 1)
                        }),
                    };
                    web.finish_load_module(ticket, web.keep_module(key, parsed));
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
    /// Finds out what a script means by the name and attributes of a module.
    ///
    /// # Errors
    ///
    /// Fails with a message if it can mean nothing.
    fn find_module(
        &self,
        script: &js::code::Script,
        specifier: &JsStr,
        attributes: &[(JsStr, JsStr)],
    ) -> std::result::Result<Wanted, String> {
        let kind = attributes.iter().find(|(name, _)| name.is("type"));
        let kind = kind.map(|(_, kind)| kind.to_string());
        let scope = self.scope_of(self.realm().global);
        let in_window = scope.is_some_and(|scope| scope.window.is_some());
        if let Some(kind) = &kind
            && !["json", "css", "text"].contains(&kind.as_str())
        {
            return Err(format!("\"{kind}\" is not a valid module type."));
        }
        let kind = kind.unwrap_or_default();
        if kind == "css" && !in_window {
            return Err("\"css\" is not a valid module type here.".to_owned());
        }
        let base = script.mark.base.as_ref().unwrap_or(&script.name);
        let base = match Url::parse(base, None) {
            Some(_) => base.clone(),
            None => self.base_url(self.document()).to_string(),
        };
        let name = specifier.to_string();
        match self.resolve_module(&base, &name) {
            Some(url) => Ok(Wanted { url, kind, base }),
            None => Err(format!(
                "Failed to resolve module specifier \"{name}\". Relative references must start with either \"/\", \"./\", or \"../\"."
            )),
        }
    }

    /// Reads a module and checks the names of those it asks for.
    ///
    /// # Errors
    ///
    /// Fails if its source is not valid or a name can mean nothing.
    fn read_as_module(&self, text: &str, name: &str, line: u32) -> Result<Gc<Module>> {
        let module = self.parse_module(text.as_bytes(), name, line)?;
        let Some(script) = module.script() else {
            return Ok(module);
        };
        for (specifier, attributes) in module.wanted() {
            if let Err(message) = self.find_module(script, specifier, attributes) {
                return Err(self.fail(js::vm::ErrorKind::Type, &message));
            }
        }
        Ok(module)
    }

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
    fn new_sheet(&self, text: &str, url: &Url) -> Result {
        let class = self.get(self.realm().global, self.key("CSSStyleSheet"))?;
        let options = self.new_object();
        let all = js::shape::Attributes::ALL;
        self.put(
            options,
            self.key("baseURL"),
            self.text(&url.to_string()),
            all,
        );
        let sheet = self.construct(class, &[options.into()], class)?;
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
        let mut scopes = web.hold(Vec::<Value>::new());
        if !for_window {
            let form = crate::form::owner_of(node);
            for node in [Some(node.owner()), form, Some(node)].into_iter().flatten() {
                scopes.push(web.wrap(node));
            }
        }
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
    ///
    /// The body does not see the handler by its name. A body that says the
    /// name is therefore written as a method, which has no binding of its own.
    fn compile_function(&self, name: &str, params: &str, body: &str) -> Result {
        let units: Vec<u16> = body.encode_utf16().collect();
        let given: Vec<u16> = params.encode_utf16().collect();
        self.check_code(
            "function",
            js::string::Chars::Wide(&given),
            js::string::Chars::Wide(&units),
        )?;
        let handler = if body.contains(name) {
            format!("({{{name}({params}) {{\n{body}\n}}}}).{name}")
        } else {
            format!("function {name}({params}) {{\n{body}\n}}")
        };
        let source = format!(
            "function(...s){{with(s[0]||{{}})with(s.length>2?s[1]:{{}})with(s[s.length-1]||{{}}){{return {handler}}}}}"
        );
        self.new_function_from(source.as_bytes(), &Rc::default())
    }
}
