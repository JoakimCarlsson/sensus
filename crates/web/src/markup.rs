//! The methods that turn markup into nodes without cleaning it, and back.

use crate::bind::{Class, call};
use crate::document;
use crate::web::Web;
use dom::{Kind, Mode, Node, NodeRef, name};
use html::{Options, Parser, Step};
use js::object::Obj;
use js::value::{Result, Value};

/// Where new nodes go.
#[derive(Clone, Copy)]
enum Place {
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

/// Returns the node that holds what is inside of a node.
fn holder(node: NodeRef) -> NodeRef {
    match node.as_element().and_then(|element| element.inner.get()) {
        Some(contents) if node.is_html(name::template) => contents,
        _ => node,
    }
}

/// Turns markup into nodes as if it was inside of a node, with the shadow roots
/// it declares. Its scripts run only when `runs` is set.
fn parse(web: &Web, around: NodeRef, markup: &str, runs: bool) -> NodeRef {
    let context = match around.kind() {
        Kind::Element => around,
        Kind::Shadow => around.as_shadow().expect("it is a shadow root").host,
        _ => Node::html(&web.heap, around.owner(), name::template),
    };
    let global = document::info(around.owner()).and_then(|info| info.global.get());
    let options = Options {
        scripting: global.is_some(),
        shadow_roots: true,
        srcdoc: false,
    };
    let fragment = html::parse_fragment(&web.heap, context, markup, options);
    for node in crate::node::with_shadows(fragment) {
        if node.shadow().is_some() {
            web.has_shadows.set(true);
        }
        if node.is_html(name::script) && !runs {
            web.info(node).is_started.set(true);
        }
    }
    web.load_pictures_in(fragment);
    fragment
}

/// Turns markup into nodes as if it was inside of a node.
pub fn fragment_of(web: &Web, around: NodeRef, markup: &str) -> NodeRef {
    parse(web, around, markup, false)
}

/// Puts what markup stands for somewhere.
///
/// # Errors
///
/// Fails when nothing can go there.
fn put(web: &Web, this: Obj, args: &[Value], place: Place) -> Result {
    let node = web.node(this);
    let around = match place {
        Place::Inside | Place::First | Place::Last => holder(node),
        _ => match node.parent() {
            Some(parent) => parent,
            None => return Ok(Value::UNDEFINED),
        },
    };
    if around.kind() == Kind::Document {
        let message = "Markup cannot be put into a document.";
        return Err(web.fail_dom("HierarchyRequestError", message));
    }
    let context = if around == holder(node) { node } else { around };
    let runs = web.flag(args[1], "runScripts");
    let made = parse(web, context, &web.string(args[0]), runs);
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
    let markup = html::inner_html_with(web.node(this), true, &shows);
    Ok(web.text(&markup))
}

/// Makes a document from markup. Its scripts never run.
pub fn parse_document(web: &Web, markup: &str, url: url::Url, shadow_roots: bool) -> NodeRef {
    let document = web.new_document(Mode::Html, url, "text/html");
    let options = Options {
        shadow_roots,
        ..Options::default()
    };
    let mut parser = Parser::new(document, options);
    parser.feed(markup);
    parser.finish();
    web.heap
        .pause(|| while !matches!(parser.run(&web.heap), Step::Done) {});
    if shadow_roots && crate::node::with_shadows(document).any(|node| node.shadow().is_some()) {
        web.has_shadows.set(true);
    }
    for node in crate::node::with_shadows(document) {
        if node.is_html(name::script) {
            web.info(node).is_started.set(true);
        }
    }
    document
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Element ShadowRoot",
        &[
            call("setHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Inside)
            }),
            call("prependHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::First)
            }),
            call("appendHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Last)
            }),
            call("getHTML", get),
        ],
    ),
    (
        "Element CharacterData",
        &[
            call("beforeHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Before)
            }),
            call("afterHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::After)
            }),
            call("replaceWithHTMLUnsafe", |web, this, args| {
                put(web, this, args, Place::Instead)
            }),
        ],
    ),
    (
        "Document",
        &[call("static parseHTMLUnsafe", |web, _, args| {
            let markup = web.string(args[0]);
            let made = parse_document(web, &markup, document::blank(), true);
            Ok(web.wrap(made))
        })],
    ),
];
