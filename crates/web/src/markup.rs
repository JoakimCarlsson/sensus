//! The methods that turn markup into nodes, and back.

use crate::bind::{Class, call};
use crate::document;
use crate::flowing::stream;
use crate::sanitizer::{Asked, Wish};
use crate::web::Web;
use dom::{Kind, Mode, Node, NodeRef, name};
use html::{Options, Parser};
use js::object::Obj;
use js::value::{Result, Value};
use std::rc::Rc;

/// Where new nodes go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// They replace what is inside.
    Inside,
    /// Before what is inside.
    First,
    /// After what is inside.
    Last,
    /// Before the node.
    Before,
    /// After the node.
    After,
    /// They replace the node.
    Instead,
}

impl Place {
    /// Returns the start of the names of the methods that put markup there.
    fn word(self) -> &'static str {
        match self {
            Place::Inside => "set",
            Place::First => "prepend",
            Place::Last => "append",
            Place::Before => "before",
            Place::After => "after",
            Place::Instead => "replaceWith",
        }
    }

    /// Reports whether it is inside of the node.
    fn is_inside(self) -> bool {
        matches!(self, Place::Inside | Place::First | Place::Last)
    }

    /// Returns what reports call a method that does not clean markup.
    pub(crate) fn sink(self, node: NodeRef, is_stream: bool) -> String {
        let owner = match node.kind() {
            _ if !self.is_inside() => "Node",
            Kind::Shadow => "ShadowRoot",
            _ => "Element",
        };
        let word = self.word();
        let method = match (is_stream, self) {
            (false, _) => word.to_owned(),
            (true, Place::Inside) => "stream".to_owned(),
            (true, _) => format!("stream{}{}", word[..1].to_uppercase(), &word[1..]),
        };
        format!("{owner} {method}HTMLUnsafe")
    }
}

/// Returns the node that holds what is inside of a node.
fn holder(node: NodeRef) -> NodeRef {
    match node.as_element().and_then(|element| element.inner.get()) {
        Some(contents) if node.is_html(name::template) => contents,
        _ => node,
    }
}

/// Returns the node that markup goes into, or nothing if there is none.
///
/// # Errors
///
/// Fails when no markup can go there.
pub(crate) fn around(web: &Web, node: NodeRef, place: Place) -> Result<Option<NodeRef>> {
    let found = match place.is_inside() {
        true => holder(node),
        false => match node.parent() {
            Some(parent) => parent,
            None => return Ok(None),
        },
    };
    let is_fitting = match found.kind() {
        Kind::Element => {
            (place == Place::Inside || !found.is_html(name::html)) && !found.is_html(name::template)
        }
        Kind::Shadow => true,
        Kind::Fragment => found == holder(node) || found.is_template_contents(),
        _ => false,
    };
    if is_fitting {
        return Ok(Some(found));
    }
    let message = "Markup cannot be put there.";
    Err(web.fail_dom("HierarchyRequestError", message))
}

/// Returns the element that markup is read as if it was inside of, given the
/// node it goes into.
pub(crate) fn context_of(web: &Web, around: NodeRef) -> NodeRef {
    match around.kind() {
        Kind::Element => around,
        Kind::Shadow => around.as_shadow().expect("it is a shadow root").host,
        _ => Node::html(&web.heap, around.owner(), name::template),
    }
}

/// Returns the choices for the parser of markup that goes into a node of a
/// document.
pub(crate) fn options_for(web: &Web, document: NodeRef) -> Options {
    let global = document::info(document).and_then(|info| info.global.get());
    let has_scripts = global.is_some() && web.device.get().has_scripts;
    Options {
        scripting: has_scripts && !web.is_without_scripts(document),
        shadow_roots: true,
        srcdoc: false,
    }
}

/// Turns markup into nodes as if it was inside of a node, with the shadow roots
/// it declares. The page it is for is the one of `document`.
fn parse(web: &Web, around: NodeRef, document: NodeRef, markup: &str, wish: &Wish) -> NodeRef {
    let context = context_of(web, around);
    let options = options_for(web, document);
    let filter = wish.filter.clone();
    let made = html::parse_fragment(&web.heap, context, markup, options, filter);
    if crate::node::with_shadows(made.0).any(|node| node.shadow().is_some()) {
        web.has_shadows.set(true);
    }
    web.follow_scripts(made, wish.runs);
    web.inherit_registry(around, made.0);
    web.load_pictures_in(made.0);
    made.0
}

/// Turns markup into nodes as if it was inside of a node.
pub fn fragment_of(web: &Web, around: NodeRef, markup: &str) -> NodeRef {
    parse(web, around, around.owner(), markup, &Wish::default())
}

/// Puts what markup stands for somewhere, after cleaning it if `is_safe` is
/// set.
///
/// # Errors
///
/// Fails when nothing can go there.
fn put(web: &Web, this: Obj, args: &[Value], place: Place, is_safe: bool) -> Result {
    let node = web.node(this);
    let (markup, asked) = match is_safe {
        true => (web.string(args[0]), Asked::Options(args[1], None)),
        false => {
            let sink = place.sink(node, false);
            web.compliant_markup(node, args[0], args[1], &sink, false)?
        }
    };
    let Some(around) = around(web, node, place)? else {
        return Ok(Value::UNDEFINED);
    };
    if is_safe && crate::script::is_script(context_of(web, around)) {
        return Ok(Value::UNDEFINED);
    }
    let wish = asked.settle(web)?;
    let made = parse(web, around, node.owner(), &markup, &wish);
    match place {
        Place::Inside => web.replace_all(around, Some(made)),
        Place::First => web.insert(around, made, around.first())?,
        Place::Last => web.insert(around, made, None)?,
        Place::Before => web.insert(around, made, Some(node))?,
        Place::After => web.insert(around, made, node.next())?,
        Place::Instead => web.replace(around, made, node)?,
    }
    Ok(Value::UNDEFINED)
}

/// Returns the markup inside of a node with the shadow roots that are asked
/// for.
fn get(web: &Web, this: Obj, args: &[Value]) -> Result {
    let all = web.flag(args[0], "serializableShadowRoots");
    let list = web.field(args[0], "shadowRoots").as_object();
    let named: Vec<NodeRef> = list
        .iter()
        .flat_map(|list| list.dense().iter())
        .filter_map(|value| web.as_node(*value))
        .collect();
    let shows = |root: NodeRef| {
        let shadow = root.as_shadow().expect("it is a shadow root");
        (all && shadow.options.get().serializable) || named.contains(&root)
    };
    let lacks = |host: NodeRef| web.registry_of(host).is_none();
    let marks = |node: NodeRef| web.marks_registry(node);
    let markup = html::inner_html_with(web.node(this), true, &shows, &lacks, &marks);
    Ok(web.text(&markup))
}

/// Makes a document from markup, without what a configuration does not allow.
/// Its scripts never run.
pub fn parse_document(
    web: &Web,
    markup: &str,
    url: url::Url,
    shadow_roots: bool,
    filter: Option<Rc<html::Sanitizer>>,
) -> NodeRef {
    let document = web.new_document(Mode::Html, url, "text/html");
    if let Some(own) = document::info(document) {
        own.takes_shadows.set(shadow_roots);
    }
    let options = Options {
        shadow_roots,
        ..Options::default()
    };
    let mut parser = Parser::new(document, options);
    parser.sanitize(filter);
    parser.feed(markup);
    parser.finish();
    web.heap.pause(|| parser.run_through(&web.heap));
    if shadow_roots && crate::node::with_shadows(document).any(|node| node.shadow().is_some()) {
        web.has_shadows.set(true);
    }
    crate::node::with_shadows(document).for_each(|node| crate::details::note_parsed(web, node));
    web.silence_scripts(document);
    document
}

impl Web {
    /// Keeps the scripts of a fragment that was read from markup from ever
    /// running, or only the one that has no end if they run.
    pub(crate) fn follow_scripts(
        &self,
        (fragment, unfinished): (NodeRef, Option<NodeRef>),
        runs: bool,
    ) {
        if !runs {
            return self.silence_scripts(fragment);
        }
        for node in crate::node::with_shadows(fragment) {
            if crate::script::is_script(node) {
                self.trust_parsed_script(node);
            }
        }
        if let Some(node) = unfinished {
            self.silence_scripts(node);
        }
    }

    /// Keeps the scripts in a node from ever running.
    pub(crate) fn silence_scripts(&self, top: NodeRef) {
        for node in crate::node::with_shadows(top) {
            if crate::script::is_script(node) {
                let own = self.info(node);
                own.is_started.set(true);
                own.is_ordered.set(true);
            }
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Element ShadowRoot",
        &[
            call("setHTML", |web, this, args| {
                put(web, this, args, Place::Inside, true)
            }),
            call("prependHTML", |web, this, args| {
                put(web, this, args, Place::First, true)
            }),
            call("appendHTML", |web, this, args| {
                put(web, this, args, Place::Last, true)
            }),
            call("setHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Inside, false)
            }),
            call("prependHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::First, false)
            }),
            call("appendHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Last, false)
            }),
            call("streamHTML", |web, this, args| {
                stream(web, this, args, Place::Inside, true)
            }),
            call("streamPrependHTML", |web, this, args| {
                stream(web, this, args, Place::First, true)
            }),
            call("streamAppendHTML", |web, this, args| {
                stream(web, this, args, Place::Last, true)
            }),
            call("streamHTMLUnsafe", |web, this, args| {
                stream(web, this, args, Place::Inside, false)
            }),
            call("streamPrependHTMLUnsafe", |web, this, args| {
                stream(web, this, args, Place::First, false)
            }),
            call("streamAppendHTMLUnsafe", |web, this, args| {
                stream(web, this, args, Place::Last, false)
            }),
            call("getHTML", get),
        ],
    ),
    (
        "Element CharacterData",
        &[
            call("beforeHTML", |web, this, args| {
                put(web, this, args, Place::Before, true)
            }),
            call("afterHTML", |web, this, args| {
                put(web, this, args, Place::After, true)
            }),
            call("replaceWithHTML", |web, this, args| {
                put(web, this, args, Place::Instead, true)
            }),
            call("beforeHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Before, false)
            }),
            call("afterHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::After, false)
            }),
            call("replaceWithHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Instead, false)
            }),
            call("streamBeforeHTML", |web, this, args| {
                stream(web, this, args, Place::Before, true)
            }),
            call("streamAfterHTML", |web, this, args| {
                stream(web, this, args, Place::After, true)
            }),
            call("streamReplaceWithHTML", |web, this, args| {
                stream(web, this, args, Place::Instead, true)
            }),
            call("streamBeforeHTMLUnsafe", |web, this, args| {
                stream(web, this, args, Place::Before, false)
            }),
            call("streamAfterHTMLUnsafe", |web, this, args| {
                stream(web, this, args, Place::After, false)
            }),
            call("streamReplaceWithHTMLUnsafe", |web, this, args| {
                stream(web, this, args, Place::Instead, false)
            }),
        ],
    ),
    (
        "Document",
        &[
            call("static parseHTML", |web, _, args| {
                let wish = web.read_wish(args[1], true)?;
                let markup = web.string(args[0]);
                let made = parse_document(web, &markup, document::blank(), true, wish.filter);
                Ok(web.wrap(made))
            }),
            call("static parseHTMLUnsafe", |web, _, args| {
                let sink = "Document parseHTMLUnsafe";
                let node = web.scope().document();
                let (markup, asked) = web.compliant_markup(node, args[0], args[1], sink, false)?;
                let wish = asked.settle(web)?;
                let made = parse_document(web, &markup, document::blank(), true, wish.filter);
                Ok(web.wrap(made))
            }),
        ],
    ),
];
