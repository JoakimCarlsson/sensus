//! The interface `Element`, attributes and what all kinds of nodes with
//! children share.

use crate::bind::{Class, both, call};
use crate::collection::{self, Filter};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::info::info;
use crate::object::data;
use crate::web::Web;
use css::{Matcher, Plain, SelectorList};
use dom::{Atom, Attribute, Kind, Mode, Namespace, Node, NodeRef, Quirks, ShadowOptions, name};
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;

/// The data of a `NamedNodeMap`: the element.
struct MapData(NodeRef);

unsafe impl Trace for MapData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The properties of a `NamedNodeMap`.
static ATTRIBUTES: Rules = Rules {
    item: Some(|web, object, index| {
        let node = map_node(object);
        let attribute = node
            .as_element()?
            .attributes()
            .get(index as usize)
            .cloned()?;
        Some(web.wrap(web.attr_node(node, &attribute)))
    }),
    count: Some(|_, object| {
        let node = map_node(object);
        node.as_element()
            .map_or(0, |element| element.attributes().len() as u32)
    }),
    named: Some(|web, object, name| {
        let node = map_node(object);
        let found = find_attribute(node, name)?;
        Some(web.wrap(web.attr_node(node, &found)))
    }),
    names: Some(|_, object| {
        let node = map_node(object);
        let Some(element) = node.as_element() else {
            return Vec::new();
        };
        let is_html = is_html(node);
        let mut names: Vec<String> = Vec::new();
        for attribute in &*element.attributes() {
            let name = attribute.qualified().to_string();
            let is_visible = !is_html || !name.bytes().any(|byte| byte.is_ascii_uppercase());
            if is_visible && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }),
    ..Rules::NONE
};

/// Returns the element of a `NamedNodeMap`.
fn map_node(object: Obj) -> NodeRef {
    data::<MapData>(&object)
        .expect("the object is a map of attributes")
        .0
}

/// Reports whether an element is an HTML element in an HTML document.
pub fn is_html(node: NodeRef) -> bool {
    let is_html = node
        .as_element()
        .is_some_and(|element| element.namespace == Namespace::Html);
    is_html
        && node
            .owner()
            .as_document()
            .is_some_and(|document| document.mode.get() == Mode::Html)
}

/// Returns the attribute with a full name.
pub(crate) fn find_attribute(node: NodeRef, name: &str) -> Option<Attribute> {
    let name = if is_html(node) && name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    };
    let element = node.as_element()?;
    let attributes = element.attributes();
    let mut known = attributes.iter();
    known
        .find(|known| {
            if known.prefix.is_empty() {
                known.local == *name.as_str()
            } else {
                known.qualified() == *name.as_str()
            }
        })
        .cloned()
}

/// Returns the attribute with a namespace and name.
fn find_attribute_ns(node: NodeRef, url: &str, local: &str) -> Option<Attribute> {
    let namespace = Namespace::from_url(url);
    let element = node.as_element()?;
    let attributes = element.attributes();
    let mut known = attributes.iter();
    known
        .find(|known| known.namespace == namespace && known.local == *local)
        .cloned()
}

/// Returns the value of an attribute as a node.
pub fn attr_value(node: NodeRef) -> String {
    let Some(attr) = node.as_attr() else {
        return String::new();
    };
    let own = attr.attribute.borrow();
    let owner = attr.element.get();
    let element = owner.as_ref().and_then(|owner| owner.as_element());
    match element.and_then(|element| element.attribute_ns(own.namespace, own.local)) {
        Some(value) => value.to_string(),
        None => own.value.to_string(),
    }
}

/// Reports whether a text can be the name of an attribute.
fn is_attribute_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['\0', '\t', '\n', '\x0c', '\r', ' ', '/', '=', '>'])
}

/// Reports whether a text can be the name of an element.
pub fn is_element_name(name: &str) -> bool {
    let Some(first) = name.chars().next() else {
        return false;
    };
    if first.is_ascii_alphabetic() {
        return !name.contains(['\0', '\t', '\n', '\x0c', '\r', ' ', '/', '>']);
    }
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-._:".contains(c) || c >= '\u{80}';
    (first == ':' || first == '_' || first >= '\u{80}') && name.chars().skip(1).all(is_plain)
}

/// Splits a full name into prefix and local name and checks both.
///
/// # Errors
///
/// Fails when the name is not valid or does not fit the namespace.
pub fn split_name(
    web: &Web,
    url: &str,
    name: &str,
    is_attribute: bool,
) -> Result<(Namespace, Atom, Atom)> {
    let (prefix, local) = match name.split_once(':') {
        Some((prefix, local)) => (prefix, local),
        None => ("", name),
    };
    let has_prefix = name.contains(':');
    let is_valid = if is_attribute {
        is_attribute_name(local)
    } else {
        is_element_name(local)
    };
    let bad_prefix = has_prefix
        && (prefix.is_empty() || prefix.contains(['\0', '\t', '\n', '\x0c', '\r', ' ', '/', '>']));
    if !is_valid || bad_prefix {
        let message =
            format!("The qualified name provided ('{name}') contains an invalid character");
        return Err(web.fail_dom("InvalidCharacterError", &message));
    }
    let namespace = Namespace::from_url(url);
    let is_xmlns = name == "xmlns" || prefix == "xmlns";
    if (has_prefix && namespace == Namespace::None)
        || (prefix == "xml" && namespace != Namespace::Xml)
        || (is_xmlns != (namespace == Namespace::Xmlns))
    {
        let message = format!(
            "The namespace URI provided ('{url}') is not valid for the qualified name provided ('{name}')"
        );
        return Err(web.fail_dom("NamespaceError", &message));
    }
    Ok((namespace, Atom::new(prefix), Atom::new(local)))
}

impl Web {
    /// Returns the node for an attribute an element has.
    pub fn attr_node(&self, node: NodeRef, attribute: &Attribute) -> NodeRef {
        let info = self.info(node);
        let is_wanted = |known: &NodeRef| {
            known.as_attr().is_some_and(|attr| {
                let own = attr.attribute.borrow();
                own.local == attribute.local && own.namespace == attribute.namespace
            })
        };
        let known = info.attrs.borrow().iter().copied().find(is_wanted);
        if let Some(known) = known {
            return known;
        }
        let made = Node::attr(&self.heap, node.owner(), attribute.clone());
        if let Some(attr) = made.as_attr() {
            attr.element.set(Some(node));
        }
        info.attrs.borrow_mut().push(made);
        made
    }

    /// Separates the node of an attribute from an element that lost it.
    pub fn forget_attr(&self, node: NodeRef, removed: &Attribute) {
        let Some(info) = info(node) else { return };
        info.attrs.borrow_mut().retain(|known| {
            let Some(attr) = known.as_attr() else {
                return false;
            };
            let mut own = attr.attribute.borrow_mut();
            let is_removed = own.local == removed.local && own.namespace == removed.namespace;
            if is_removed {
                own.value = removed.value.clone();
                attr.element.set(None);
            }
            !is_removed
        });
    }

    /// Changes the value of an attribute through its node.
    pub fn set_attr_value(&self, node: NodeRef, value: &str) {
        let Some(attr) = node.as_attr() else { return };
        let mut changed = attr.attribute.borrow().clone();
        changed.value = value.into();
        match attr.element.get() {
            Some(owner) => self.put_attribute(owner, changed),
            None => *attr.attribute.borrow_mut() = changed,
        }
    }

    /// Gives an element an attribute by its node. Returns the one it replaces.
    fn put_attr(&self, node: NodeRef, made: NodeRef) -> Result<Option<NodeRef>> {
        let attr = made.as_attr().expect("the argument was converted");
        if attr.element.get() == Some(node) {
            return Ok(Some(made));
        }
        if attr.element.get().is_some() {
            let message = "The node provided is an attribute node that is already an attribute of another Element";
            return Err(self.fail_dom("InUseAttributeError", message));
        }
        let mut attribute = attr.attribute.borrow().clone();
        let given = self.text(&attribute.value);
        let namespace = attribute.namespace.url();
        let verified =
            self.compliant_attribute(node, attribute.local.as_str(), namespace, given)?;
        if attr.element.get().is_some() {
            let message = "The node provided is an attribute node that is already an attribute of another Element";
            return Err(self.fail_dom("InUseAttributeError", message));
        }
        attribute.value = verified.into();
        *attr.attribute.borrow_mut() = attribute.clone();
        let old = find_attribute_ns(node, attribute.namespace.url(), attribute.local.as_str());
        let old = old.map(|old| {
            let old_node = self.attr_node(node, &old);
            self.forget_attr(node, &old);
            old_node
        });
        made.adopt_into(self, node.owner());
        attr.element.set(Some(node));
        self.info(node).attrs.borrow_mut().push(made);
        self.put_attribute(node, attribute);
        Ok(old)
    }

    /// Reads selectors.
    ///
    /// # Errors
    ///
    /// Fails when they are not valid.
    pub fn selectors(&self, text: &str) -> Result<std::rc::Rc<SelectorList>> {
        if let Some(known) = self.known_selectors.borrow().get(text) {
            return Ok(known.clone());
        }
        let Some(list) = SelectorList::parse(text) else {
            let message = format!("'{text}' is not a valid selector.");
            return Err(self.fail_dom("SyntaxError", &message));
        };
        let list = std::rc::Rc::new(list);
        let mut known = self.known_selectors.borrow_mut();
        if known.len() >= 512 {
            known.clear();
        }
        known.insert(text.to_owned(), list.clone());
        Ok(list)
    }

    /// Turns markup into nodes as if it was inside of an element, and does what
    /// is asked of the parser. The elements get their registries of custom
    /// elements from `around`, the node the markup goes into.
    ///
    /// # Errors
    ///
    /// Fails when the markup of an XML document is not well formed.
    pub fn parse_fragment_in(
        &self,
        context: NodeRef,
        around: NodeRef,
        markup: &str,
        wish: &crate::sanitizer::Wish,
    ) -> Result<NodeRef> {
        let is_xml = context
            .owner()
            .as_document()
            .is_some_and(|document| document.mode.get() == Mode::Xml);
        if is_xml {
            let made = crate::xml::parse_fragment(self, context, markup)?;
            self.follow_scripts((made, None), wish.runs);
            return Ok(made);
        }
        let options = html::Options {
            scripting: !context.is_html(name::template)
                && self.device.get().has_scripts
                && crate::document::info(context.owner())
                    .is_some_and(|info| info.global.get().is_some()),
            ..html::Options::default()
        };
        let filter = wish.filter.clone();
        let made = html::parse_fragment(&self.heap, context, markup, options, filter);
        self.follow_scripts(made, wish.runs);
        let fragment = made.0;
        self.inherit_registry(around, fragment);
        self.load_pictures_in(fragment);
        Ok(fragment)
    }

    /// Turns the arguments of methods such as `append` into one node.
    pub fn nodes_from(&self, document: NodeRef, args: &[Value]) -> Result<NodeRef> {
        let make = |value: &Value| match self.as_node(*value) {
            Some(node) => node,
            None => Node::text(&self.heap, document, self.string(*value)),
        };
        if let [one] = args {
            return Ok(make(one));
        }
        let fragment = Node::fragment(&self.heap, document);
        for value in args {
            self.insert(fragment, make(value), None)?;
        }
        Ok(fragment)
    }
}

/// Moves an attribute's node into a document.
trait AdoptAttr {
    /// Moves it.
    fn adopt_into(self, web: &Web, document: NodeRef);
}

impl AdoptAttr for NodeRef {
    fn adopt_into(self, web: &Web, document: NodeRef) {
        dom::Tree::adopt(self, &web.heap, document);
    }
}

/// Returns the next or previous sibling that is an element.
fn sibling(node: NodeRef, step: fn(&NodeRef) -> Option<NodeRef>) -> Option<NodeRef> {
    std::iter::successors(step(&node), step).find(|node| node.kind() == Kind::Element)
}

/// Returns the full name of an argument, in lower case for HTML.
fn attribute_name(web: &Web, node: NodeRef, value: Value) -> String {
    let name = web.string(value);
    if is_html(node) {
        name.to_ascii_lowercase()
    } else {
        name
    }
}

/// Changes an attribute by its full name.
fn set_attribute(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let name = attribute_name(web, node, args[0]);
    if !is_attribute_name(&name) {
        let message = format!("'{name}' is not a valid attribute name.");
        return Err(web.fail_dom("InvalidCharacterError", &message));
    }
    let value = web.compliant_attribute(node, &name, "", args[1])?;
    let attribute = match find_attribute(node, &name) {
        Some(known) => Attribute {
            value: value.into(),
            ..known
        },
        None => Attribute::new(Atom::new(&name), value),
    };
    web.put_attribute(node, attribute);
    Ok(Value::UNDEFINED)
}

/// Adds or removes an attribute.
fn toggle_attribute(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let name = attribute_name(web, node, args[0]);
    if !is_attribute_name(&name) {
        let message = format!("'{name}' is not a valid attribute name.");
        return Err(web.fail_dom("InvalidCharacterError", &message));
    }
    let force = args[1].as_bool();
    match find_attribute(node, &name) {
        Some(known) if force != Some(true) => {
            web.drop_attribute(node, known.namespace, known.local);
            Ok(Value::FALSE)
        }
        Some(_) => Ok(Value::TRUE),
        None if force != Some(false) => {
            web.set_attribute(node, Atom::new(&name), "");
            Ok(Value::TRUE)
        }
        None => Ok(Value::FALSE),
    }
}

/// Returns the nearest element that matches selectors.
fn closest(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let list = web.selectors(&web.string(args[0]))?;
    let environment = crate::state::Live::new(web, node);
    let matcher = Matcher::new(&environment).with_scope(node);
    let mut around = std::iter::once(node).chain(node.ancestors());
    let found = around.find(|node| node.kind() == Kind::Element && matcher.matches(&list, *node));
    Ok(web.wrap_or_null(found))
}

/// Inserts a node next to or into an element.
///
/// # Errors
///
/// Fails when the place is unknown or the node cannot go there.
fn insert_adjacent(web: &Web, node: NodeRef, place: &str, made: NodeRef) -> Result<bool> {
    match place.to_ascii_lowercase().as_str() {
        "beforebegin" | "afterend" => {
            let Some(parent) = node.parent() else {
                return Ok(false);
            };
            let next = if place.eq_ignore_ascii_case("afterend") {
                node.next()
            } else {
                Some(node)
            };
            web.insert(parent, made, next)?;
        }
        "afterbegin" => web.insert(node, made, node.first())?,
        "beforeend" => web.insert(node, made, None)?,
        _ => {
            let message = format!(
                "The value provided ('{place}') is not one of 'beforebegin', 'afterbegin', 'beforeend', or 'afterend'."
            );
            return Err(web.fail_dom("SyntaxError", &message));
        }
    }
    Ok(true)
}

/// Inserts markup next to or into an element.
fn insert_adjacent_html(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let place = web.string(args[0]);
    let is_outside = ["beforebegin", "afterend"].contains(&place.to_ascii_lowercase().as_str());
    let sink = "Element insertAdjacentHTML";
    let (markup, wish) = web.compliant_old_markup(node, args[1], sink, false)?;
    let mut context = node;
    if is_outside {
        context = match node.parent() {
            Some(parent) if parent.kind() != Kind::Document => parent,
            _ => {
                let message = "The element has no parent";
                return Err(web.fail_dom("NoModificationAllowedError", message));
            }
        };
    }
    if context.kind() != Kind::Element || (is_html(context) && context.is_html(name::html)) {
        context = Node::html(&web.heap, node.owner(), name::body);
    }
    let around = node.parent().filter(|_| is_outside).unwrap_or(node);
    let made = web.parse_fragment_in(context, around, &markup, &wish)?;
    insert_adjacent(web, node, &place, made)?;
    Ok(Value::UNDEFINED)
}

/// Replaces an element by markup.
fn set_outer_html(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.node(this);
    let sink = "Element outerHTML";
    let (markup, wish) = web.compliant_old_markup(node, args[0], sink, false)?;
    let Some(parent) = node.parent() else {
        return Ok(Value::UNDEFINED);
    };
    let context = match parent.kind() {
        Kind::Document => {
            let message =
                "This element's parent is of type '#document', which is not an element node.";
            return Err(web.fail_dom("NoModificationAllowedError", message));
        }
        Kind::Element => parent,
        _ => Node::html(&web.heap, node.owner(), name::body),
    };
    let made = web.parse_fragment_in(context, parent, &markup, &wish)?;
    web.replace(parent, made, node)?;
    Ok(Value::UNDEFINED)
}

/// Returns the markup of a node, as XML in documents of that kind.
fn markup(web: &Web, node: NodeRef, outer: bool) -> Result {
    let is_xml = node
        .owner()
        .as_document()
        .is_some_and(|document| document.mode.get() == Mode::Xml);
    if is_xml {
        return crate::xml::write(web, node, outer, true).map(|text| web.text(&text));
    }
    let marks = |node: NodeRef| web.marks_registry(node);
    let scripting =
        crate::document::info(node.owner()).is_some_and(|info| info.global.get().is_some());
    Ok(web.text(&if outer {
        html::outer_html_with(node, scripting, &marks)
    } else {
        html::inner_html_with(node, scripting, &|_| false, &|_| false, &marks)
    }))
}

/// Gives an element a shadow root, with the registry of custom elements the
/// options name, or that of its document.
fn attach_shadow(web: &Web, this: Obj, args: &[Value]) -> Result {
    let options = args[0];
    let host = web.node(this);
    let is = |name: &str, wanted: &str| web.string_field(options, name).as_deref() == Some(wanted);
    let registry = web.chosen_registry(host.owner(), options)?;
    let options = ShadowOptions {
        open: is("mode", "open"),
        delegates_focus: web.flag(options, "delegatesFocus"),
        clonable: web.flag(options, "clonable"),
        serializable: web.flag(options, "serializable"),
        manual_slots: is("slotAssignment", "manual"),
        declarative: false,
        null_registry: false,
        forgets_null_registry: false,
        is_browsers: false,
    };
    let had_one = host.shadow().is_some();
    let root = web.attach_shadow(host, options)?;
    if !had_one {
        web.bind_shadow(root, registry);
    }
    Ok(web.wrap(root))
}

/// Removes an attribute through a map or element.
fn remove_named(web: &Web, node: NodeRef, found: Option<Attribute>) -> Result {
    let Some(found) = found else {
        return Err(web.fail_dom("NotFoundError", "There is no such attribute"));
    };
    let made = web.attr_node(node, &found);
    web.drop_attribute(node, found.namespace, found.local);
    Ok(web.wrap(made))
}

/// Returns the elements below with a full name.
pub fn by_tag(web: &Web, node: NodeRef, name: &str) -> Obj {
    let filter = if name == "*" {
        Filter::Tag(None)
    } else {
        let lower = if crate::custom::is_html_document(node.owner()) {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        };
        Filter::Tag(Some((Atom::new(name), Atom::new(&lower))))
    };
    collection::elements(web, node, filter)
}

/// Returns the elements below with a namespace and name.
pub fn by_tag_ns(web: &Web, node: NodeRef, args: &[Value]) -> Obj {
    let (url, local) = (web.string(args[0]), web.string(args[1]));
    let namespace = (url != "*").then(|| Namespace::from_url(&url));
    let local = (local != "*").then(|| Atom::new(&local));
    collection::elements(web, node, Filter::TagIn(namespace, local))
}

/// Returns the elements below with classes.
pub fn by_class(web: &Web, node: NodeRef, names: &str) -> Obj {
    let classes = crate::tokens::split(names);
    let classes = classes.iter().map(|class| Atom::new(class)).collect();
    let in_quirks = node
        .owner()
        .as_document()
        .is_some_and(|document| document.quirks.get() == Quirks::Yes);
    collection::elements(web, node, Filter::Classes(classes, in_quirks))
}

/// Returns the address of a namespace, or `null` for none.
fn url_value(web: &Web, namespace: Namespace) -> Value {
    let url = namespace.url();
    web.optional(Some(url).filter(|url| !url.is_empty()))
}

/// Returns a sibling after or before a node that is none of the arguments.
fn viable(
    web: &Web,
    node: NodeRef,
    args: &[Value],
    step: fn(&NodeRef) -> Option<NodeRef>,
) -> Option<NodeRef> {
    let is_given = |node: &NodeRef| args.iter().any(|value| web.as_node(*value) == Some(*node));
    std::iter::successors(step(&node), step).find(|node| !is_given(node))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Element",
        &[
            call("namespaceURI", |web, this, _| {
                let node = web.node(this);
                let element = node.as_element().expect("the interface was checked");
                Ok(url_value(web, element.namespace))
            }),
            call("prefix", |web, this, _| {
                let node = web.node(this);
                let element = node.as_element().expect("the interface was checked");
                let prefix = Some(element.prefix.get().as_str());
                Ok(web.optional(prefix.filter(|prefix| !prefix.is_empty())))
            }),
            call("localName", |web, this, _| {
                let node = web.node(this);
                let element = node.as_element().expect("the interface was checked");
                Ok(web.name_value(element.local.as_str()))
            }),
            call("tagName", |web, this, _| {
                Ok(web.name_value(&crate::node::tag_name(web.node(this))))
            }),
            call("hasAttributes", |web, this, _| {
                let node = web.node(this);
                let element = node.as_element().expect("the interface was checked");
                Ok((!element.attributes().is_empty()).into())
            }),
            call("attributes", |web, this, _| {
                web.kept(this, "attributes", || {
                    let interface = Interface::named("NamedNodeMap");
                    Ok(web.new_exotic(interface, &ATTRIBUTES, MapData(web.node(this))))
                })
            }),
            call("getAttributeNames", |web, this, _| {
                let node = web.node(this);
                let list = web.new_array(&[]);
                let element = node.as_element().expect("the interface was checked");
                for attribute in &*element.attributes() {
                    web.push(list, web.text(attribute.qualified().as_str()));
                }
                Ok(list.into())
            }),
            call("getAttribute", |web, this, args| {
                let found = find_attribute(web.node(this), &web.string(args[0]));
                Ok(web.optional(found.as_ref().map(|found| &*found.value)))
            }),
            call("getAttributeNS", |web, this, args| {
                let (url, local) = (web.string(args[0]), web.string(args[1]));
                let found = find_attribute_ns(web.node(this), &url, &local);
                Ok(web.optional(found.as_ref().map(|found| &*found.value)))
            }),
            call("setAttribute", set_attribute),
            call("setAttributeNS", |web, this, args| {
                let (url, name) = (web.string(args[0]), web.string(args[1]));
                let (namespace, prefix, local) = split_name(web, &url, &name, true)?;
                let node = web.node(this);
                let value =
                    web.compliant_attribute(node, local.as_str(), namespace.url(), args[2])?;
                let attribute = Attribute {
                    namespace,
                    prefix,
                    local,
                    value: value.into(),
                };
                web.put_attribute(web.node(this), attribute);
                Ok(Value::UNDEFINED)
            }),
            call("removeAttribute", |web, this, args| {
                let node = web.node(this);
                if let Some(found) = find_attribute(node, &web.string(args[0])) {
                    web.drop_attribute(node, found.namespace, found.local);
                }
                Ok(Value::UNDEFINED)
            }),
            call("removeAttributeNS", |web, this, args| {
                let namespace = Namespace::from_url(&web.string(args[0]));
                let local = Atom::new(&web.string(args[1]));
                web.drop_attribute(web.node(this), namespace, local);
                Ok(Value::UNDEFINED)
            }),
            call("toggleAttribute", toggle_attribute),
            call("hasAttribute", |web, this, args| {
                let found = find_attribute(web.node(this), &web.string(args[0]));
                Ok(found.is_some().into())
            }),
            call("hasAttributeNS", |web, this, args| {
                let (url, local) = (web.string(args[0]), web.string(args[1]));
                Ok(find_attribute_ns(web.node(this), &url, &local)
                    .is_some()
                    .into())
            }),
            call("getAttributeNode", |web, this, args| {
                let node = web.node(this);
                let found = find_attribute(node, &web.string(args[0]));
                Ok(web.wrap_or_null(found.map(|found| web.attr_node(node, &found))))
            }),
            call("getAttributeNodeNS", |web, this, args| {
                let node = web.node(this);
                let (url, local) = (web.string(args[0]), web.string(args[1]));
                let found = find_attribute_ns(node, &url, &local);
                Ok(web.wrap_or_null(found.map(|found| web.attr_node(node, &found))))
            }),
            call("setAttributeNode", |web, this, args| {
                let made = web.as_node(args[0]).expect("the argument was converted");
                Ok(web.wrap_or_null(web.put_attr(web.node(this), made)?))
            }),
            call("setAttributeNodeNS", |web, this, args| {
                let made = web.as_node(args[0]).expect("the argument was converted");
                Ok(web.wrap_or_null(web.put_attr(web.node(this), made)?))
            }),
            call("removeAttributeNode", |web, this, args| {
                let node = web.node(this);
                let made = web.as_node(args[0]).expect("the argument was converted");
                let attr = made.as_attr().expect("the argument was converted");
                let is_own = attr.element.get() == Some(node);
                let found = is_own.then(|| attr.attribute.borrow().clone());
                remove_named(web, node, found)
            }),
            call("attachShadow", attach_shadow),
            call("shadowRoot", |web, this, _| {
                let shadow = web.node(this).shadow().filter(|root| {
                    root.as_shadow()
                        .is_some_and(|shadow| shadow.options.get().open)
                });
                Ok(web.wrap_or_null(shadow))
            }),
            call("closest", closest),
            call("matches", |web, this, args| {
                let node = web.node(this);
                web.settle_looks(node.owner());
                let list = web.selectors(&web.string(args[0]))?;
                let environment = crate::state::Live::new(web, node);
                let matcher = Matcher::new(&environment).with_scope(node);
                Ok(matcher.matches(&list, node).into())
            }),
            call("webkitMatchesSelector", |web, this, args| {
                let node = web.node(this);
                let list = web.selectors(&web.string(args[0]))?;
                Ok(Matcher::new(&Plain)
                    .with_scope(node)
                    .matches(&list, node)
                    .into())
            }),
            call("insertAdjacentElement", |web, this, args| {
                let made = web.as_node(args[1]).expect("the argument was converted");
                let is_there = insert_adjacent(web, web.node(this), &web.string(args[0]), made)?;
                Ok(if is_there { args[1] } else { Value::NULL })
            }),
            call("insertAdjacentText", |web, this, args| {
                let node = web.node(this);
                let made = Node::text(&web.heap, node.owner(), web.string(args[1]));
                insert_adjacent(web, node, &web.string(args[0]), made)?;
                Ok(Value::UNDEFINED)
            }),
            call("insertAdjacentHTML", insert_adjacent_html),
            both(
                "innerHTML",
                |web, this, _| markup(web, web.node(this), false),
                |web, this, args| {
                    let node = web.node(this);
                    let sink = "Element innerHTML";
                    let (markup, wish) = web.compliant_old_markup(node, args[0], sink, false)?;
                    let made = web.parse_fragment_in(node, node, &markup, &wish)?;
                    let target = match node.as_element().and_then(|element| element.inner.get()) {
                        Some(contents) if node.is_html(name::template) => contents,
                        _ => node,
                    };
                    web.replace_all(target, Some(made));
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "outerHTML",
                |web, this, _| markup(web, web.node(this), true),
                set_outer_html,
            ),
        ],
    ),
    (
        "Element Document",
        &[
            call("getElementsByTagName", |web, this, args| {
                Ok(by_tag(web, web.node(this), &web.string(args[0])).into())
            }),
            call("getElementsByTagNameNS", |web, this, args| {
                Ok(by_tag_ns(web, web.node(this), args).into())
            }),
            call("getElementsByClassName", |web, this, args| {
                Ok(by_class(web, web.node(this), &web.string(args[0])).into())
            }),
        ],
    ),
    (
        "Element Document DocumentFragment ShadowRoot",
        &[
            call("children", |web, this, _| {
                web.kept(this, "children", || {
                    Ok(collection::elements(web, web.node(this), Filter::Children))
                })
            }),
            call("firstElementChild", |web, this, _| {
                let mut children = web.node(this).children();
                Ok(web.wrap_or_null(children.find(|node| node.kind() == Kind::Element)))
            }),
            call("lastElementChild", |web, this, _| {
                let last = web.node(this).last();
                let found = std::iter::successors(last, |node| node.previous())
                    .find(|node| node.kind() == Kind::Element);
                Ok(web.wrap_or_null(found))
            }),
            call("childElementCount", |web, this, _| {
                let children = web.node(this).children();
                let count = children.filter(|node| node.kind() == Kind::Element).count();
                Ok((count as u32).into())
            }),
            call("prepend", |web, this, args| {
                let node = web.node(this);
                let made = web.nodes_from(node.owner(), args)?;
                web.insert(node, made, node.first())?;
                Ok(Value::UNDEFINED)
            }),
            call("append", |web, this, args| {
                let node = web.node(this);
                let made = web.nodes_from(node.owner(), args)?;
                web.insert(node, made, None)?;
                Ok(Value::UNDEFINED)
            }),
            call("replaceChildren", |web, this, args| {
                let node = web.node(this);
                let made = web.nodes_from(node.owner(), args)?;
                web.check_child(node, made)?;
                web.replace_all(node, Some(made));
                Ok(Value::UNDEFINED)
            }),
            call("moveBefore", |web, this, args| {
                let made = web.as_node(args[0]).expect("the argument was converted");
                web.move_before(web.node(this), made, web.as_node(args[1]))?;
                Ok(Value::UNDEFINED)
            }),
            call("querySelector", |web, this, args| {
                let node = web.node(this);
                let list = web.selectors(&web.string(args[0]))?;
                let environment = crate::state::Live::new(web, node);
                let host = node.as_shadow().map(|shadow| shadow.host);
                let matcher = Matcher::new(&environment).with_scope(node).with_host(host);
                let found = matcher.find(node, &list).next();
                Ok(web.wrap_or_null(found))
            }),
            call("querySelectorAll", |web, this, args| {
                let node = web.node(this);
                let list = web.selectors(&web.string(args[0]))?;
                let environment = crate::state::Live::new(web, node);
                let host = node.as_shadow().map(|shadow| shadow.host);
                let matcher = Matcher::new(&environment).with_scope(node).with_host(host);
                let found: Vec<NodeRef> = matcher.find(node, &list).collect();
                Ok(collection::fixed(web, found).into())
            }),
        ],
    ),
    (
        "Element CharacterData DocumentType",
        &[
            call("before", |web, this, args| {
                let node = web.node(this);
                let Some(parent) = node.parent() else {
                    return Ok(Value::UNDEFINED);
                };
                let previous = viable(web, node, args, |node| node.previous());
                let made = web.nodes_from(node.owner(), args)?;
                let next = match previous {
                    Some(previous) => previous.next(),
                    None => parent.first(),
                };
                web.insert(parent, made, next)?;
                Ok(Value::UNDEFINED)
            }),
            call("after", |web, this, args| {
                let node = web.node(this);
                let Some(parent) = node.parent() else {
                    return Ok(Value::UNDEFINED);
                };
                let next = viable(web, node, args, |node| node.next());
                let made = web.nodes_from(node.owner(), args)?;
                web.insert(parent, made, next)?;
                Ok(Value::UNDEFINED)
            }),
            call("replaceWith", |web, this, args| {
                let node = web.node(this);
                let Some(parent) = node.parent() else {
                    return Ok(Value::UNDEFINED);
                };
                let next = viable(web, node, args, |node| node.next());
                let made = web.nodes_from(node.owner(), args)?;
                if node.parent() == Some(parent) {
                    web.replace(parent, made, node)?;
                } else {
                    web.insert(parent, made, next)?;
                }
                Ok(Value::UNDEFINED)
            }),
            call("remove", |web, this, _| {
                web.remove(web.node(this));
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Element CharacterData",
        &[
            call("previousElementSibling", |web, this, _| {
                let found = sibling(web.node(this), |node| node.previous());
                Ok(web.wrap_or_null(found))
            }),
            call("nextElementSibling", |web, this, _| {
                Ok(web.wrap_or_null(sibling(web.node(this), |node| node.next())))
            }),
        ],
    ),
    (
        "NamedNodeMap",
        &[
            call("length", |web, this, _| {
                let count = ATTRIBUTES.count.map_or(0, |count| count(web, this));
                Ok(count.into())
            }),
            call("item", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as u32;
                let found = ATTRIBUTES.item.and_then(|item| item(web, this, index));
                Ok(found.unwrap_or(Value::NULL))
            }),
            call("getNamedItem", |web, this, args| {
                let node = map_node(this);
                let found = find_attribute(node, &web.string(args[0]));
                Ok(web.wrap_or_null(found.map(|found| web.attr_node(node, &found))))
            }),
            call("getNamedItemNS", |web, this, args| {
                let node = map_node(this);
                let (url, local) = (web.string(args[0]), web.string(args[1]));
                let found = find_attribute_ns(node, &url, &local);
                Ok(web.wrap_or_null(found.map(|found| web.attr_node(node, &found))))
            }),
            call("setNamedItem", |web, this, args| {
                let made = web.as_node(args[0]).expect("the argument was converted");
                Ok(web.wrap_or_null(web.put_attr(map_node(this), made)?))
            }),
            call("setNamedItemNS", |web, this, args| {
                let made = web.as_node(args[0]).expect("the argument was converted");
                Ok(web.wrap_or_null(web.put_attr(map_node(this), made)?))
            }),
            call("removeNamedItem", |web, this, args| {
                let node = map_node(this);
                remove_named(web, node, find_attribute(node, &web.string(args[0])))
            }),
            call("removeNamedItemNS", |web, this, args| {
                let node = map_node(this);
                let (url, local) = (web.string(args[0]), web.string(args[1]));
                remove_named(web, node, find_attribute_ns(node, &url, &local))
            }),
        ],
    ),
    (
        "Attr",
        &[
            call("namespaceURI", |web, this, _| {
                let node = web.node(this);
                let attr = node.as_attr().expect("the interface was checked");
                Ok(url_value(web, attr.attribute.borrow().namespace))
            }),
            call("prefix", |web, this, _| {
                let node = web.node(this);
                let attr = node.as_attr().expect("the interface was checked");
                let prefix = attr.attribute.borrow().prefix.as_str();
                Ok(web.optional(Some(prefix).filter(|prefix| !prefix.is_empty())))
            }),
            call("localName", |web, this, _| {
                let node = web.node(this);
                let attr = node.as_attr().expect("the interface was checked");
                Ok(web.text(attr.attribute.borrow().local.as_str()))
            }),
            call("name", |web, this, _| {
                Ok(web.text(&crate::node::name_of(web.node(this))))
            }),
            both(
                "value",
                |web, this, _| Ok(web.text(&attr_value(web.node(this)))),
                |web, this, args| {
                    web.set_attr_checked(web.node(this), args[0])?;
                    Ok(Value::UNDEFINED)
                },
            ),
            call("ownerElement", |web, this, _| {
                let node = web.node(this);
                let attr = node.as_attr().expect("the interface was checked");
                Ok(web.wrap_or_null(attr.element.get()))
            }),
            call("specified", |_, _, _| Ok(Value::TRUE)),
        ],
    ),
    (
        "HTMLTemplateElement",
        &[call("content", |web, this, _| {
            let node = web.node(this);
            Ok(web.wrap_or_null(node.as_element().and_then(|element| element.inner.get())))
        })],
    ),
];

impl Web {
    /// Checks whether a node can become the only child of another.
    ///
    /// # Errors
    ///
    /// Fails when it cannot.
    fn check_child(&self, parent: NodeRef, node: NodeRef) -> Result<()> {
        self.check_insert(parent, node, None, false)
    }

    /// Moves a node within its tree without taking it out.
    ///
    /// # Errors
    ///
    /// Fails when the node cannot go there.
    fn move_before(&self, parent: NodeRef, node: NodeRef, child: Option<NodeRef>) -> Result<()> {
        let same_tree = crate::node::outer_root(parent) == crate::node::outer_root(node);
        let is_movable = matches!(
            node.kind(),
            Kind::Element | Kind::Text | Kind::CData | Kind::Comment | Kind::Instruction
        );
        if !same_tree || !is_movable || parent.kind() == Kind::Document && !same_tree {
            let message = "The node cannot be moved here without being removed";
            return Err(self.fail_dom("HierarchyRequestError", message));
        }
        self.check_insert(parent, node, child, false)?;
        let child = if child == Some(node) {
            node.next()
        } else {
            child
        };
        self.move_now(parent, node, child);
        Ok(())
    }

    /// Fails because an argument is not what it should be.
    pub fn fail_argument(&self, message: &str) -> js::value::Thrown {
        self.fail(ErrorKind::Type, message)
    }

    /// Returns references as a list that is safe while programs run.
    pub fn hold<T: gc::Trace>(&self, all: Vec<T>) -> List<'_, T> {
        List::from_vec(&self.heap, all)
    }

    /// Returns the windows and workers there are now.
    pub fn all_globals(&self) -> List<'_, Obj> {
        let all = self.roots.globals.borrow().clone();
        self.hold(all)
    }
}
