//! XPath: `document.evaluate` and what belongs to it.

mod parse;
mod run;

use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::NodeRef;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use parse::{Expr, Problem, parse};
use run::{Context, Found, Item, run};
use std::cell::Cell;

/// The data of an evaluator, which has none.
struct EvaluatorData;

unsafe impl Trace for EvaluatorData {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of an expression.
struct ExpressionData(Expr);

unsafe impl Trace for ExpressionData {
    fn trace(&self, _: &mut Marker) {}
}

/// The content of a result.
enum Content {
    /// A number.
    Number(f64),
    /// Text.
    Text(String),
    /// Whether something holds.
    Bool(bool),
    /// Nodes.
    Nodes(Vec<NodeRef>),
}

/// The data of a result.
struct ResultData {
    /// The type a program asked for or got.
    kind: u16,
    /// What was found.
    content: Content,
    /// How many nodes a program took.
    taken: Cell<usize>,
    /// The document, with what version it had.
    document: (NodeRef, u64),
}

unsafe impl Trace for ResultData {
    fn trace(&self, marker: &mut Marker) {
        self.document.0.trace(marker);
        if let Content::Nodes(nodes) = &self.content {
            nodes.trace(marker);
        }
    }
}

impl ResultData {
    /// Reports whether the document changed since nodes were found.
    fn is_stale(&self) -> bool {
        (4..=5).contains(&self.kind) && version(self.document.0) != self.document.1
    }
}

/// Returns the nodes an expression finds about a node, for tools that search
/// a document; none if it is not an expression or finds no nodes.
pub fn search(text: &str, node: NodeRef) -> Option<Vec<NodeRef>> {
    let expr = parse(text, &mut |_| Ok(None)).ok()?;
    let context = Context {
        item: Item::of(node),
        position: 1,
        size: 1,
    };
    let Ok(Found::Items(items)) = run(&expr, &context) else {
        return None;
    };
    let nodes = items.into_iter().filter_map(|item| match item {
        Item::Node(node) => Some(node),
        Item::Attribute(..) => None,
    });
    Some(nodes.collect())
}

/// Returns a number that changes with a document.
fn version(document: NodeRef) -> u64 {
    document.as_document().map_or(0, |own| own.version.get())
}

/// Returns the data of a result.
fn result(object: &Obj) -> &ResultData {
    data::<ResultData>(object).expect("the interface was checked")
}

/// Reads an expression.
///
/// # Errors
///
/// Throws when it is not one.
fn read(web: &Web, text: &str, resolver: Value) -> Result<Expr> {
    let mut resolve = |prefix: &str| {
        if resolver.is_nullish() {
            return Ok(None);
        }
        let found = match resolver.as_object().and_then(|_| web.as_node(resolver)) {
            Some(node) => web.wrap(node),
            None => resolver,
        };
        let args = [web.text(prefix)];
        let space = web.call_object(found, "lookupNamespaceURI", Value::UNDEFINED, &args);
        let space = space.map_err(|_| Problem::Thrown)?;
        if space.is_nullish() {
            return Ok(None);
        }
        let space = web.to_str(space).map_err(|_| Problem::Thrown)?;
        Ok(Some(space.to_string()))
    };
    parse(text, &mut resolve).map_err(|problem| match problem {
        Problem::Thrown | Problem::Namespace => {
            if matches!(problem, Problem::Thrown) {
                web.take_exception();
            }
            web.fail_dom(
                "NamespaceError",
                &format!("The string '{text}' contains unresolvable namespaces."),
            )
        }
        Problem::Syntax => web.fail_dom(
            "SyntaxError",
            &format!("The string '{text}' is not a valid XPath expression."),
        ),
    })
}

/// Finds what an expression is about a node and makes a result of it.
fn evaluate(web: &Web, expr: &Expr, node: NodeRef, kind: Value) -> Result {
    let context = Context {
        item: Item::of(node),
        position: 1,
        size: 1,
    };
    let mismatch = || {
        let message =
            "The result is not a node set, and therefore cannot be converted to the desired type.";
        web.fail(ErrorKind::Type, message)
    };
    let found = run(expr, &context).map_err(|_| mismatch())?;
    let mut kind = kind.as_number().unwrap_or(0.0) as u16;
    if kind == 0 {
        kind = match found {
            Found::Number(_) => 1,
            Found::Text(_) => 2,
            Found::Bool(_) => 3,
            Found::Items(_) => 4,
        };
    }
    let content = match kind {
        1 => Content::Number(found.number()),
        2 => Content::Text(found.text()),
        3 => Content::Bool(found.is_true()),
        4..=9 => {
            let Found::Items(mut items) = found else {
                return Err(mismatch());
            };
            if kind >= 8 {
                items.truncate(1);
            }
            let nodes = items.into_iter().filter_map(|item| match item {
                Item::Node(node) => Some(node),
                Item::Attribute(node, at) => {
                    let element = node.as_element()?;
                    let attribute = element.attributes().get(at as usize)?.clone();
                    Some(web.attr_node(node, &attribute))
                }
            });
            Content::Nodes(nodes.collect())
        }
        _ => {
            let message = "The result type provided is not supported.";
            return Err(web.fail_dom("NotSupportedError", message));
        }
    };
    let document = node.owner();
    let made = ResultData {
        kind,
        content,
        taken: Cell::new(0),
        document: (document, version(document)),
    };
    let interface = Interface::named("XPathResult");
    Ok(web.new_platform(interface, made).into())
}

/// Returns the nodes of a result of some types.
///
/// # Errors
///
/// Throws when it has another type.
fn nodes<'r>(web: &Web, own: &'r ResultData, kinds: [u16; 2]) -> Result<&'r [NodeRef]> {
    match &own.content {
        Content::Nodes(nodes) if kinds.contains(&own.kind) => Ok(nodes),
        _ => Err(web.fail(ErrorKind::Type, "The result type is not the wanted one.")),
    }
}

/// Fails because a result has another type.
fn fail_type(web: &Web, wanted: &str) -> Result {
    let message = format!("The result type is not {wanted}.");
    Err(web.fail(ErrorKind::Type, &message))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "XPathEvaluator",
        &[call(NEW, |web, proto, _| {
            let interface = Interface::named("XPathEvaluator");
            Ok(web
                .new_platform_with(proto, interface, EvaluatorData)
                .into())
        })],
    ),
    (
        "Document XPathEvaluator",
        &[
            call("evaluate", |web, _, args| {
                let expr = read(web, &web.string(args[0]), args[2])?;
                let node = web.as_node(args[1]).expect("the argument was converted");
                evaluate(web, &expr, node, args[3])
            }),
            call("createExpression", |web, _, args| {
                let expr = read(web, &web.string(args[0]), args[1])?;
                let interface = Interface::named("XPathExpression");
                Ok(web.new_platform(interface, ExpressionData(expr)).into())
            }),
            call("createNSResolver", |_, _, args| Ok(args[0])),
        ],
    ),
    (
        "XPathExpression",
        &[call("evaluate", |web, this, args| {
            let expr = data::<ExpressionData>(&this).expect("the interface was checked");
            let node = web.as_node(args[0]).expect("the argument was converted");
            evaluate(web, &expr.0, node, args[1])
        })],
    ),
    (
        "XPathResult",
        &[
            call("resultType", |_, this, _| {
                Ok(u32::from(result(&this).kind).into())
            }),
            call("numberValue", |web, this, _| match result(&this).content {
                Content::Number(number) => Ok(number.into()),
                _ => fail_type(web, "a number"),
            }),
            call("stringValue", |web, this, _| match &result(&this).content {
                Content::Text(text) => Ok(web.text(text)),
                _ => fail_type(web, "a string"),
            }),
            call("booleanValue", |web, this, _| match result(&this).content {
                Content::Bool(is) => Ok(is.into()),
                _ => fail_type(web, "a boolean"),
            }),
            call("singleNodeValue", |web, this, _| {
                let nodes = nodes(web, result(&this), [8, 9])?;
                Ok(web.wrap_or_null(nodes.first().copied()))
            }),
            call("invalidIteratorState", |_, this, _| {
                Ok(result(&this).is_stale().into())
            }),
            call("snapshotLength", |web, this, _| {
                Ok((nodes(web, result(&this), [6, 7])?.len() as u32).into())
            }),
            call("iterateNext", |web, this, _| {
                let own = result(&this);
                let nodes = nodes(web, own, [4, 5])?;
                if own.is_stale() {
                    let message = "The document has mutated since the result was returned.";
                    return Err(web.fail_dom("InvalidStateError", message));
                }
                let at = own.taken.get();
                own.taken.set(at + 1);
                Ok(web.wrap_or_null(nodes.get(at).copied()))
            }),
            call("snapshotItem", |web, this, args| {
                let nodes = nodes(web, result(&this), [6, 7])?;
                let at = args[0].as_number().unwrap_or(0.0) as usize;
                Ok(web.wrap_or_null(nodes.get(at).copied()))
            }),
        ],
    ),
];
