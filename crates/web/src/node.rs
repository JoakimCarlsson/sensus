//! The interface `Node` and questions about the tree.

use crate::bind::{Class, both, call};
use crate::collection::{self, Filter};
use crate::custom::is_valid_name;
use crate::idl::Interface;
use crate::web::Web;
use dom::{Atom, Kind, Namespace, Node, NodeRef, Tree, name};
use js::object::Obj;
use js::value::{Result, Value};
use std::cmp::Ordering;

/// Returns the interface of HTML elements with a name.
pub fn interface_for_name(local: Atom) -> Interface {
    const NAMES: &[(&str, Interface)] = &[
        ("a", Interface::named("HTMLAnchorElement")),
        ("area", Interface::named("HTMLAreaElement")),
        ("audio", Interface::named("HTMLAudioElement")),
        ("base", Interface::named("HTMLBaseElement")),
        ("blockquote q", Interface::named("HTMLQuoteElement")),
        ("body", Interface::named("HTMLBodyElement")),
        ("br", Interface::named("HTMLBRElement")),
        ("button", Interface::named("HTMLButtonElement")),
        ("canvas", Interface::named("HTMLCanvasElement")),
        ("caption", Interface::named("HTMLTableCaptionElement")),
        ("col colgroup", Interface::named("HTMLTableColElement")),
        ("data", Interface::named("HTMLDataElement")),
        ("datalist", Interface::named("HTMLDataListElement")),
        ("del ins", Interface::named("HTMLModElement")),
        ("details", Interface::named("HTMLDetailsElement")),
        ("dialog", Interface::named("HTMLDialogElement")),
        ("dir", Interface::named("HTMLDirectoryElement")),
        ("div", Interface::named("HTMLDivElement")),
        ("dl", Interface::named("HTMLDListElement")),
        ("embed", Interface::named("HTMLEmbedElement")),
        ("fieldset", Interface::named("HTMLFieldSetElement")),
        ("font", Interface::named("HTMLFontElement")),
        ("form", Interface::named("HTMLFormElement")),
        ("frame", Interface::named("HTMLFrameElement")),
        ("frameset", Interface::named("HTMLFrameSetElement")),
        ("h1 h2 h3 h4 h5 h6", Interface::named("HTMLHeadingElement")),
        ("head", Interface::named("HTMLHeadElement")),
        ("hr", Interface::named("HTMLHRElement")),
        ("html", Interface::named("HTMLHtmlElement")),
        ("iframe", Interface::named("HTMLIFrameElement")),
        ("img", Interface::named("HTMLImageElement")),
        ("input", Interface::named("HTMLInputElement")),
        ("label", Interface::named("HTMLLabelElement")),
        ("legend", Interface::named("HTMLLegendElement")),
        ("li", Interface::named("HTMLLIElement")),
        ("link", Interface::named("HTMLLinkElement")),
        ("listing pre xmp", Interface::named("HTMLPreElement")),
        ("map", Interface::named("HTMLMapElement")),
        ("marquee", Interface::named("HTMLMarqueeElement")),
        ("menu", Interface::named("HTMLMenuElement")),
        ("meta", Interface::named("HTMLMetaElement")),
        ("meter", Interface::named("HTMLMeterElement")),
        ("object", Interface::named("HTMLObjectElement")),
        ("ol", Interface::named("HTMLOListElement")),
        ("optgroup", Interface::named("HTMLOptGroupElement")),
        ("option", Interface::named("HTMLOptionElement")),
        ("output", Interface::named("HTMLOutputElement")),
        ("p", Interface::named("HTMLParagraphElement")),
        ("param", Interface::named("HTMLParamElement")),
        ("picture", Interface::named("HTMLPictureElement")),
        ("progress", Interface::named("HTMLProgressElement")),
        ("script", Interface::named("HTMLScriptElement")),
        ("select", Interface::named("HTMLSelectElement")),
        ("slot", Interface::named("HTMLSlotElement")),
        ("source", Interface::named("HTMLSourceElement")),
        ("span", Interface::named("HTMLSpanElement")),
        ("style", Interface::named("HTMLStyleElement")),
        ("table", Interface::named("HTMLTableElement")),
        (
            "tbody tfoot thead",
            Interface::named("HTMLTableSectionElement"),
        ),
        ("td th", Interface::named("HTMLTableCellElement")),
        ("template", Interface::named("HTMLTemplateElement")),
        ("textarea", Interface::named("HTMLTextAreaElement")),
        ("time", Interface::named("HTMLTimeElement")),
        ("title", Interface::named("HTMLTitleElement")),
        ("tr", Interface::named("HTMLTableRowElement")),
        ("track", Interface::named("HTMLTrackElement")),
        ("ul", Interface::named("HTMLUListElement")),
        ("video", Interface::named("HTMLVideoElement")),
    ];
    const PLAIN: &str = " abbr acronym address article aside b basefont bdi bdo big center cite code \
                         dd dfn dt em figcaption figure footer header hgroup i kbd main mark nav \
                         nobr noembed noframes noscript plaintext rb rp rt rtc ruby s samp search \
                         section selectedcontent small strike strong sub summary sup tt u var wbr ";
    let local = local.as_str();
    let found = NAMES
        .iter()
        .find(|(names, _)| names.split(' ').any(|known| known == local));
    if let Some((_, interface)) = found {
        return *interface;
    }
    let is_plain = PLAIN.split_ascii_whitespace().any(|known| known == local);
    if is_plain || is_valid_name(local) {
        return Interface::named("HTMLElement");
    }
    Interface::named("HTMLUnknownElement")
}

/// Returns the interface of an SVG element.
fn interface_for_svg(local: Atom) -> Interface {
    let local = local.as_str();
    let upper = ["a", "svg", "tspan", "mpath"];
    let name = if upper.contains(&local) {
        let name = match local {
            "tspan" => "TSpan".to_owned(),
            "mpath" => "MPath".to_owned(),
            _ => local.to_ascii_uppercase(),
        };
        format!("SVG{name}Element")
    } else if let Some(rest) = local.strip_prefix("fe").filter(|rest| !rest.is_empty()) {
        format!("SVGFE{rest}Element")
    } else {
        let mut chars = local.chars();
        let first = chars.next().map(|first| first.to_ascii_uppercase());
        format!("SVG{}{}Element", first.unwrap_or(' '), chars.as_str())
    };
    Interface::find(name.as_bytes())
        .filter(|interface| !interface.is_nameless())
        .unwrap_or(Interface::named("SVGElement"))
}

/// Returns the interface of a node.
pub fn interface_of(node: NodeRef) -> Interface {
    match node.kind() {
        Kind::Element => {
            let element = node.as_element().expect("the kind says so");
            match element.namespace {
                Namespace::Html => interface_for_name(element.local),
                Namespace::Svg => interface_for_svg(element.local),
                Namespace::MathMl => Interface::named("MathMLElement"),
                _ => Interface::named("Element"),
            }
        }
        Kind::Text => Interface::named("Text"),
        Kind::CData => Interface::named("CDATASection"),
        Kind::Comment => Interface::named("Comment"),
        Kind::Instruction => Interface::named("ProcessingInstruction"),
        Kind::Doctype => Interface::named("DocumentType"),
        Kind::Document => crate::document::interface_of(node),
        Kind::Fragment => Interface::named("DocumentFragment"),
        Kind::Shadow => Interface::named("ShadowRoot"),
        Kind::Attr => Interface::named("Attr"),
    }
}

/// Reports whether a node is text or a CDATA section.
#[inline]
pub fn is_text(node: NodeRef) -> bool {
    matches!(node.kind(), Kind::Text | Kind::CData)
}

/// Returns the top of the tree a node is in.
pub fn root(node: NodeRef) -> NodeRef {
    node.ancestors().last().unwrap_or(node)
}

/// Returns the top of the tree, going on from shadow roots to their hosts.
pub fn outer_root(node: NodeRef) -> NodeRef {
    let mut top = root(node);
    while let Some(shadow) = top.as_shadow() {
        top = root(shadow.host);
    }
    top
}

/// Reports whether a node is in a document.
pub fn is_connected(node: NodeRef) -> bool {
    outer_root(node).kind() == Kind::Document
}

/// Reports whether a node is another one or around it, also from outside of a
/// shadow tree.
pub fn contains_with_shadows(outer: NodeRef, inner: NodeRef) -> bool {
    let mut next = Some(inner);
    while let Some(node) = next {
        if node == outer {
            return true;
        }
        next = node
            .parent()
            .or_else(|| node.as_shadow().map(|shadow| shadow.host));
    }
    false
}

/// Goes over a node and everything below it, shadow trees too.
pub fn with_shadows(top: NodeRef) -> impl Iterator<Item = NodeRef> {
    let mut stack = vec![top];
    std::iter::from_fn(move || {
        let node = stack.pop()?;
        if node != top
            && let Some(next) = node.next()
        {
            stack.push(next);
        }
        if let Some(first) = node.first() {
            stack.push(first);
        }
        if let Some(shadow) = node.shadow() {
            stack.push(shadow);
        }
        Some(node)
    })
}

/// Returns the place of a node among the children of its parent.
pub fn index_of(node: NodeRef) -> u32 {
    std::iter::successors(node.previous(), |node| node.previous()).count() as u32
}

/// Returns how much a node holds: characters or children.
pub fn length_of(node: NodeRef) -> u32 {
    match node.as_character() {
        Some(_) if node.kind() == Kind::Doctype => 0,
        Some(text) => unit_count(&text.data()),
        None => node.children().count() as u32,
    }
}

/// Returns the number of units of UTF-16 in a text.
pub fn unit_count(text: &str) -> u32 {
    if text.is_ascii() {
        return text.len() as u32;
    }
    text.chars().map(char::len_utf16).sum::<usize>() as u32
}

/// Returns the name of a node.
pub fn name_of(node: NodeRef) -> String {
    match node.kind() {
        Kind::Element => tag_name(node),
        Kind::Text => "#text".to_owned(),
        Kind::CData => "#cdata-section".to_owned(),
        Kind::Comment => "#comment".to_owned(),
        Kind::Instruction | Kind::Doctype => {
            let name = node.as_character().map(|text| text.name);
            name.unwrap_or(Atom::EMPTY).to_string()
        }
        Kind::Document => "#document".to_owned(),
        Kind::Fragment | Kind::Shadow => "#document-fragment".to_owned(),
        Kind::Attr => node
            .as_attr()
            .map(|attr| attr.attribute.borrow().qualified().to_string())
            .unwrap_or_default(),
    }
}

/// Returns the name of an element as programs see it.
pub fn tag_name(node: NodeRef) -> String {
    let Some(element) = node.as_element() else {
        return String::new();
    };
    let name = element.qualified();
    if element.namespace == Namespace::Html && crate::custom::is_html_document(node.owner()) {
        return name.as_str().to_ascii_uppercase();
    }
    name.to_string()
}

/// Returns the characters of a node, if it has some.
pub fn value_of(node: NodeRef) -> Option<String> {
    match node.kind() {
        Kind::Attr => Some(crate::element::attr_value(node)),
        Kind::Text | Kind::CData | Kind::Comment | Kind::Instruction => {
            node.as_character().map(|text| text.data().clone())
        }
        _ => None,
    }
}

/// Changes the value of a node as a program asks, with `change` for all but
/// attributes, which may want a trusted value.
fn set_from(web: &Web, node: NodeRef, value: Value, change: fn(&Web, NodeRef, &str)) -> Result {
    if node.kind() == Kind::Attr {
        let value = if value.is_nullish() {
            web.text("")
        } else {
            value
        };
        web.set_attr_checked(node, value)?;
    } else {
        change(web, node, &web.string(value));
    }
    Ok(Value::UNDEFINED)
}

/// Changes the characters of a node, if it has some.
fn set_value(web: &Web, node: NodeRef, value: &str) {
    match node.kind() {
        Kind::Attr => web.set_attr_value(node, value),
        Kind::Text | Kind::CData | Kind::Comment | Kind::Instruction => {
            web.replace_data(node, 0, u32::MAX, value);
        }
        _ => {}
    }
}

/// Returns the text of a node and all below it.
fn text_of(node: NodeRef) -> Option<String> {
    match node.kind() {
        Kind::Element | Kind::Fragment | Kind::Shadow => Some(node.text_content()),
        _ => value_of(node),
    }
}

/// Replaces everything in a node by text.
pub fn set_text(web: &Web, node: NodeRef, text: &str) {
    match node.kind() {
        Kind::Element | Kind::Fragment | Kind::Shadow => {
            let made = (!text.is_empty()).then(|| Node::text(&web.heap, node.owner(), text));
            web.replace_all(node, made);
        }
        _ => set_value(web, node, text),
    }
}

/// Reports whether two attribute lists hold the same.
fn same_attributes(a: NodeRef, b: NodeRef) -> bool {
    let (Some(a), Some(b)) = (a.as_element(), b.as_element()) else {
        return true;
    };
    if a.namespace != b.namespace || a.prefix.get() != b.prefix.get() || a.local != b.local {
        return false;
    }
    let (a, b) = (a.attributes(), b.attributes());
    a.len() == b.len()
        && a.iter().all(|one| {
            b.iter().any(|other| {
                one.local == other.local
                    && one.namespace == other.namespace
                    && one.value == other.value
            })
        })
}

/// Reports whether two nodes are alike, with everything below them.
pub fn is_equal(a: NodeRef, b: NodeRef) -> bool {
    let is_like = |a: NodeRef, b: NodeRef| {
        let texts = match (a.as_character(), b.as_character()) {
            (Some(a), Some(b)) => {
                a.name == b.name && *a.data() == *b.data() && a.identifiers == b.identifiers
            }
            _ => true,
        };
        let attrs = match (a.as_attr(), b.as_attr()) {
            (Some(one), Some(other)) => {
                let (one, other) = (one.attribute.borrow(), other.attribute.borrow());
                one.namespace == other.namespace
                    && one.local == other.local
                    && crate::element::attr_value(a) == crate::element::attr_value(b)
            }
            _ => true,
        };
        a.kind() == b.kind() && texts && attrs && same_attributes(a, b)
    };
    if !is_like(a, b) {
        return false;
    }
    let mut stack = vec![(a, b)];
    while let Some((a, b)) = stack.pop() {
        let (mut left, mut right) = (a.first(), b.first());
        loop {
            match (left, right) {
                (None, None) => break,
                (Some(one), Some(other)) if is_like(one, other) => {
                    stack.push((one, other));
                    left = one.next();
                    right = other.next();
                }
                _ => return false,
            }
        }
    }
    true
}

/// Returns which of two nodes comes first. A shadow tree comes before the
/// children of its host, and nodes of trees apart are in any order that stays
/// the same.
pub fn order(a: NodeRef, b: NodeRef) -> Ordering {
    let above = |node: &NodeRef| {
        let host = node.as_shadow().map(|shadow| shadow.host);
        node.parent().or(host)
    };
    let path = |node: NodeRef| {
        let mut path: Vec<NodeRef> = std::iter::successors(Some(node), above).collect();
        path.reverse();
        path
    };
    let (one, other) = (path(a), path(b));
    let shared = one.iter().zip(&other).take_while(|(a, b)| a == b).count();
    let (one, other) = match (one.get(shared), other.get(shared)) {
        (Some(one), Some(other)) => (*one, *other),
        (one, other) => return one.is_some().cmp(&other.is_some()),
    };
    if shared == 0 {
        return one.as_ptr().cmp(&other.as_ptr());
    }
    if one.as_shadow().is_some() || other.as_shadow().is_some() {
        return other.as_shadow().is_some().cmp(&one.as_shadow().is_some());
    }
    let mut later = std::iter::successors(one.next(), |node| node.next());
    if later.any(|node| node == other) {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

/// Reports whether a node comes before another one in the same tree.
pub fn is_before(a: NodeRef, b: NodeRef) -> bool {
    if a == b {
        return false;
    }
    let path = |node: NodeRef| {
        let mut path: Vec<NodeRef> = std::iter::once(node).chain(node.ancestors()).collect();
        path.reverse();
        path
    };
    let (one, other) = (path(a), path(b));
    let shared = one.iter().zip(&other).take_while(|(a, b)| a == b).count();
    match (one.get(shared), other.get(shared)) {
        (None, _) => true,
        (_, None) => false,
        (Some(one), Some(other)) => {
            std::iter::successors(one.next(), |node| node.next()).any(|node| node == *other)
        }
    }
}

/// Returns how another node lies to this one, as the bits of the interface.
fn compare_position(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (own, other) = (web.node(this), web.as_node(args[0]));
    let Some(other) = other else {
        return Ok(Value::UNDEFINED);
    };
    if own == other {
        return Ok(Value::ZERO);
    }
    let owner = |node: NodeRef| match node.as_attr() {
        Some(attr) => attr.element.get(),
        None => Some(node),
    };
    let (mine, its) = (owner(own), owner(other));
    if let (Some(_), Some(_), Some(mine), Some(its)) = (own.as_attr(), other.as_attr(), mine, its)
        && mine == its
        && let Some(element) = mine.as_element()
    {
        let place = |node: NodeRef| {
            let attr = node.as_attr()?;
            let wanted = attr.attribute.borrow();
            let attributes = element.attributes();
            attributes
                .iter()
                .position(|item| item.local == wanted.local && item.namespace == wanted.namespace)
        };
        let order = if place(other) < place(own) { 2 } else { 4 };
        return Ok(Value::int(32 | order));
    }
    let (Some(a), Some(b)) = (mine, its) else {
        let order = if own.as_ptr() < other.as_ptr() { 4 } else { 2 };
        return Ok(Value::int(1 | 32 | order));
    };
    if root(a) != root(b) {
        let order = if own.as_ptr() < other.as_ptr() { 4 } else { 2 };
        return Ok(Value::int(1 | 32 | order));
    }
    let bits = if b.contains(a) && (a != b || own.as_attr().is_some()) {
        8 | 2
    } else if a.contains(b) {
        16 | 4
    } else if is_before(b, a) {
        2
    } else {
        4
    };
    Ok(Value::int(bits))
}

/// Joins texts next to each other and drops empty ones.
fn normalize(web: &Web, this: Obj, _: &[Value]) -> Result {
    let top = web.node(this);
    let texts = top.descendants().filter(|node| node.kind() == Kind::Text);
    let texts = gc::List::from_vec(&web.heap, texts.collect::<Vec<NodeRef>>());
    for node in texts.iter().copied() {
        if node.parent().is_none() {
            continue;
        }
        let length = length_of(node);
        if length == 0 {
            web.remove(node);
            continue;
        }
        let mut data = String::new();
        let mut next = node.next();
        while let Some(more) = next.filter(|next| next.kind() == Kind::Text) {
            data.push_str(&more.as_text().expect("it is text"));
            next = more.next();
        }
        if node.next().is_some_and(|next| next.kind() == Kind::Text) {
            web.replace_data(node, length, 0, &data);
            let mut start = length;
            while let Some(more) = node.next().filter(|next| next.kind() == Kind::Text) {
                let count = length_of(more);
                web.move_ranges(more, node, start);
                start += count;
                web.remove(more);
            }
        }
    }
    Ok(Value::UNDEFINED)
}

/// Returns the namespace a prefix stands for at a node, or the one without a
/// prefix.
pub fn find_namespace(node: NodeRef, prefix: &str) -> Option<String> {
    let start = match node.kind() {
        Kind::Element => Some(node),
        Kind::Document => node.children().find(|child| child.kind() == Kind::Element),
        Kind::Attr => node.as_attr().and_then(|attr| attr.element.get()),
        Kind::Doctype | Kind::Fragment | Kind::Shadow => None,
        _ => node
            .parent()
            .filter(|parent| parent.kind() == Kind::Element),
    }?;
    match prefix {
        "xml" => return Some(Namespace::Xml.url().to_owned()),
        "xmlns" => return Some(Namespace::Xmlns.url().to_owned()),
        _ => {}
    }
    for node in std::iter::once(start).chain(start.ancestors()) {
        let Some(element) = node.as_element() else {
            break;
        };
        if element.namespace != Namespace::None && element.prefix.get() == *prefix {
            return Some(element.namespace.url().to_owned());
        }
        for attribute in &*element.attributes() {
            let fits = attribute.namespace == Namespace::Xmlns
                && if prefix.is_empty() {
                    attribute.prefix.is_empty() && attribute.local == name::xmlns
                } else {
                    attribute.prefix == name::xmlns && attribute.local == *prefix
                };
            if fits {
                return Some(attribute.value.to_string()).filter(|url| !url.is_empty());
            }
        }
    }
    None
}

/// Returns the prefix a namespace has at a node.
fn find_prefix(node: NodeRef, url: &str) -> Option<String> {
    let start = match node.kind() {
        Kind::Element => Some(node),
        Kind::Document => node.children().find(|child| child.kind() == Kind::Element),
        Kind::Attr => node.as_attr().and_then(|attr| attr.element.get()),
        Kind::Doctype | Kind::Fragment | Kind::Shadow => None,
        _ => node
            .parent()
            .filter(|parent| parent.kind() == Kind::Element),
    }?;
    for node in std::iter::once(start).chain(start.ancestors()) {
        let Some(element) = node.as_element() else {
            break;
        };
        if element.namespace.url() == url && !element.prefix.get().is_empty() {
            return Some(element.prefix.get().to_string());
        }
        for attribute in &*element.attributes() {
            if attribute.prefix == name::xmlns && *attribute.value == *url {
                return Some(attribute.local.to_string());
            }
        }
    }
    None
}

/// Copies a node as programs see it.
fn clone_node(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    if node.kind() == Kind::Shadow {
        let message = "ShadowRoot nodes are not clonable";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let deep = args[0] == Value::TRUE;
    Ok(web.wrap(web.clone_tree(node, node.owner(), deep)))
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "Node",
    &[
        call("nodeType", |web, this, _| {
            Ok(Value::int(match web.node(this).kind() {
                Kind::Element => 1,
                Kind::Attr => 2,
                Kind::Text => 3,
                Kind::CData => 4,
                Kind::Instruction => 7,
                Kind::Comment => 8,
                Kind::Document => 9,
                Kind::Doctype => 10,
                Kind::Fragment | Kind::Shadow => 11,
            }))
        }),
        call("nodeName", |web, this, _| {
            Ok(web.name_value(&name_of(web.node(this))))
        }),
        call("baseURI", |web, this, _| {
            Ok(web.text(&web.base_url(web.node(this).owner()).to_string()))
        }),
        call("isConnected", |web, this, _| {
            Ok(is_connected(web.node(this)).into())
        }),
        call("ownerDocument", |web, this, _| {
            let node = web.node(this);
            let owner = (node.kind() != Kind::Document).then(|| node.owner());
            Ok(web.wrap_or_null(owner))
        }),
        call("getRootNode", |web, this, args| {
            let node = web.node(this);
            let top = if web.flag(args[0], "composed") {
                outer_root(node)
            } else {
                root(node)
            };
            Ok(web.wrap(top))
        }),
        call("parentNode", |web, this, _| {
            Ok(web.wrap_or_null(web.node(this).parent()))
        }),
        call("parentElement", |web, this, _| {
            let parent = web.node(this).parent();
            Ok(web.wrap_or_null(parent.filter(|parent| parent.kind() == Kind::Element)))
        }),
        call("hasChildNodes", |web, this, _| {
            Ok(web.node(this).first().is_some().into())
        }),
        call("childNodes", |web, this, _| {
            web.kept(this, "childNodes", || {
                Ok(collection::live(web, web.node(this), Filter::Nodes))
            })
        }),
        call("firstChild", |web, this, _| {
            Ok(web.wrap_or_null(web.node(this).first()))
        }),
        call("lastChild", |web, this, _| {
            Ok(web.wrap_or_null(web.node(this).last()))
        }),
        call("previousSibling", |web, this, _| {
            Ok(web.wrap_or_null(web.node(this).previous()))
        }),
        call("nextSibling", |web, this, _| {
            Ok(web.wrap_or_null(web.node(this).next()))
        }),
        both(
            "nodeValue",
            |web, this, _| Ok(web.optional(value_of(web.node(this)).as_deref())),
            |web, this, args| set_from(web, web.node(this), args[0], set_value),
        ),
        both(
            "textContent",
            |web, this, _| Ok(web.optional(text_of(web.node(this)).as_deref())),
            |web, this, args| set_from(web, web.node(this), args[0], set_text),
        ),
        call("normalize", normalize),
        call("cloneNode", clone_node),
        call("isEqualNode", |web, this, args| {
            let other = web.as_node(args[0]);
            Ok(other
                .is_some_and(|other| is_equal(web.node(this), other))
                .into())
        }),
        call("isSameNode", |web, this, args| {
            Ok((web.as_node(args[0]) == Some(web.node(this))).into())
        }),
        call("compareDocumentPosition", compare_position),
        call("contains", |web, this, args| {
            let other = web.as_node(args[0]);
            Ok(other
                .is_some_and(|other| web.node(this).contains(other))
                .into())
        }),
        call("lookupPrefix", |web, this, args| {
            let url = web.string(args[0]);
            if url.is_empty() {
                return Ok(Value::NULL);
            }
            Ok(web.optional(find_prefix(web.node(this), &url).as_deref()))
        }),
        call("lookupNamespaceURI", |web, this, args| {
            let prefix = web.string(args[0]);
            let found = find_namespace(web.node(this), &prefix);
            Ok(web.optional(found.as_deref()))
        }),
        call("isDefaultNamespace", |web, this, args| {
            let wanted = web.string(args[0]);
            let found = find_namespace(web.node(this), "").unwrap_or_default();
            Ok((wanted == found).into())
        }),
        call("insertBefore", |web, this, args| {
            let node = web.as_node(args[0]).expect("the argument was converted");
            web.insert(web.node(this), node, web.as_node(args[1]))?;
            Ok(args[0])
        }),
        call("appendChild", |web, this, args| {
            let node = web.as_node(args[0]).expect("the argument was converted");
            web.insert(web.node(this), node, None)?;
            Ok(args[0])
        }),
        call("replaceChild", |web, this, args| {
            let node = web.as_node(args[0]).expect("the argument was converted");
            let child = web.as_node(args[1]).expect("the argument was converted");
            web.replace(web.node(this), node, child)?;
            Ok(args[1])
        }),
        call("removeChild", |web, this, args| {
            let child = web.as_node(args[0]).expect("the argument was converted");
            if child.parent() != Some(web.node(this)) {
                let message = "The node to be removed is not a child of this node";
                return Err(web.fail_dom("NotFoundError", message));
            }
            web.remove(child);
            Ok(args[0])
        }),
    ],
)];
