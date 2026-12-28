//! Values in the forms WebDriver uses: copies that keep what every part is, and
//! descriptions to make values from.

use crate::agent::{Agent, Session};
use crate::message::{Failure, fail, frame_name, place_named};
use crate::remote::{self, Held};
use dom::{Kind as NodeKind, NodeRef};
use js::Nature;
use js::object::Obj;
use js::shape::Attributes;
use js::value::{Kind, Value};
use js::vm::{Args, Proto, Vm};
use json::{Json, object};
use std::collections::{HashMap, HashSet};
use web::Web;

/// The name of the member that stands for an element.
const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";
/// The name of the member that stands for a shadow root.
const SHADOW: &str = "shadow-6066-11e4-a52e-4f735466cecf";
/// The name of the member that stands for a frame.
const FRAME: &str = "frame-075b-4da1-b6ba-e579c2d3230a";
/// The name of the member that stands for a window.
const WINDOW: &str = "window-fcc6-11e5-b4f8-330a88ab9d7f";
/// How deep values are copied at most: three times as deep as text, which is as
/// much as can be read again. Deeper ones have no copy.
const MOST_DEPTH: usize = 150;

/// Which shadow roots are looked into.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shadows {
    /// None.
    None,
    /// Those pages can reach.
    Open,
    /// All.
    All,
}

/// Copies one value.
struct Copier<'a> {
    /// The agent.
    agent: &'a Agent,
    /// Which shadow roots are looked into.
    shadows: Shadows,
    /// The numbers of objects by address.
    numbers: HashMap<usize, u32>,
    /// The numbers of those that are there more than once.
    repeated: HashSet<u32>,
    /// Whether a value goes on below the deepest level there can be.
    is_too_deep: bool,
}

/// Copies a value as options say, with the kind of every part.
///
/// # Errors
///
/// Fails when it is too deep and the options do not say how deep to look.
pub fn copy(agent: &Agent, value: Value, options: &Json) -> Result<Json, Failure> {
    let depth = options.get("maxDepth").as_i64();
    let more = options.get("additionalParameters");
    let nodes = more.get("maxNodeDepth").as_i64().unwrap_or(0);
    let mut copier = Copier {
        agent,
        shadows: match more.get("includeShadowTree").as_str() {
            Some("open") => Shadows::Open,
            Some("all") => Shadows::All,
            _ => Shadows::None,
        },
        numbers: HashMap::new(),
        repeated: HashSet::new(),
        is_too_deep: false,
    };
    let most = depth.map_or(MOST_DEPTH, |depth| usize::try_from(depth).unwrap_or(0));
    let mut shown = copier.value(value, most, usize::try_from(nodes).unwrap_or(0));
    if copier.is_too_deep && depth.is_none() {
        return fail("Object reference chain is too long");
    }
    copier.tidy(&mut shown);
    Ok(shown)
}

/// Returns the word for an object that is not one of the platform.
fn word_for(object: Obj) -> &'static str {
    match Vm::nature(object) {
        Nature::Array => "array",
        Nature::Function => "function",
        Nature::Error => "error",
        Nature::Date => "date",
        Nature::RegExp => "regexp",
        Nature::Map => "map",
        Nature::Set => "set",
        Nature::WeakMap => "weakmap",
        Nature::WeakSet => "weakset",
        Nature::Generator => "generator",
        Nature::Promise => "promise",
        Nature::Proxy => "proxy",
        Nature::TypedArray => "typedarray",
        Nature::Buffer => "arraybuffer",
        Nature::Host => "platformobject",
        _ => "object",
    }
}

/// Returns the global object behind a value that stands for a window.
fn window_of(web: &Web, object: Obj) -> Option<Obj> {
    let inner = web.inner_of(object);
    web.is_window(inner).then(|| web::watch::main_of(inner))
}

impl Copier<'_> {
    /// Copies a value whose parts are shown down to a depth, and nodes in it
    /// down to another.
    fn value(&mut self, value: Value, depth: usize, nodes: usize) -> Json {
        let web = self.agent.web();
        let Some(object) = value.as_object() else {
            return simple(web, value);
        };
        let address = object.as_ptr() as usize;
        let known = self.numbers.get(&address).copied();
        let number = known.unwrap_or(self.numbers.len() as u32 + 1);
        let kind = self.kind_of(object);
        let mut shown = object! { "type": kind, "weakLocalObjectReference": number };
        if known.is_some() {
            self.repeated.insert(number);
            return shown;
        }
        self.numbers.insert(address, number);
        self.is_too_deep |= depth == 0 && matches!(kind, "array" | "object" | "map" | "set");
        let content = match kind {
            "node" => {
                let node = web.as_node(value).expect("it is a node");
                Some(self.node(node, nodes))
            }
            "window" => {
                let window = window_of(web, object).expect("it is a window");
                let place = web.place_number(window);
                Some(object! { "context": self.agent.frame_id(place) })
            }
            "regexp" => Vm::regexp_parts(object).map(|(source, flags)| {
                object! { "pattern": source.to_string(), "flags": flags.to_string() }
            }),
            "date" => Vm::iso_of(object).map(Json::from),
            "array" | "nodelist" | "htmlcollection" if depth > 0 => {
                Some(self.items(object, depth - 1, nodes))
            }
            "map" | "set" if depth > 0 => Some(self.entries(object, depth - 1, nodes)),
            "object" if depth > 0 => Some(self.members(object, depth - 1, nodes)),
            _ => None,
        };
        if let Some(content) = content {
            shown.set("value", content);
        }
        shown
    }

    /// Returns the word for an object.
    fn kind_of(&self, object: Obj) -> &'static str {
        let web = self.agent.web();
        if web.as_node(object.into()).is_some() {
            return "node";
        }
        if window_of(web, object).is_some() {
            return "window";
        }
        if web::error::is_exception(object) {
            return "error";
        }
        match word_for(object) {
            "platformobject" => {
                for (name, kind) in [
                    ("NodeList", "nodelist"),
                    ("HTMLCollection", "htmlcollection"),
                ] {
                    if web.is_instance(object, Web::interface(name)) {
                        return kind;
                    }
                }
                "platformobject"
            }
            word => word,
        }
    }

    /// Copies the items of a list.
    fn items(&mut self, object: Obj, depth: usize, nodes: usize) -> Json {
        let web = self.agent.web();
        let count = web.length_of(object).unwrap_or(0.0);
        let mut items = Vec::new();
        for index in 0..count as usize {
            let item = web.get(object, web.index_key(index as f64));
            let item = item.unwrap_or_else(|_| web.take_exception());
            items.push(self.value(item, depth, nodes));
        }
        Json::Array(items)
    }

    /// Copies the entries of a map or set.
    fn entries(&mut self, object: Obj, depth: usize, nodes: usize) -> Json {
        let web = self.agent.web();
        let Some((is_map, entries)) = web.collection_entries(object) else {
            return Json::Array(Vec::new());
        };
        let entries = entries.iter().map(|(key, value)| {
            if !is_map {
                return self.value(*key, depth, nodes);
            }
            let key = match key.as_string() {
                Some(text) => Json::from(text.to_string()),
                None => self.value(*key, depth, nodes),
            };
            Json::Array(vec![key, self.value(*value, depth, nodes)])
        });
        Json::Array(entries.collect())
    }

    /// Copies the members of an object.
    fn members(&mut self, object: Obj, depth: usize, nodes: usize) -> Json {
        let web = self.agent.web();
        let Ok(keys) = web.own_keys(object) else {
            web.take_exception();
            return Json::Array(Vec::new());
        };
        let mut members = Vec::new();
        for key in keys.iter().filter(|key| key.as_symbol().is_none()) {
            let own = web.own_property(object, *key).ok().flatten();
            if !own.is_some_and(|own| own.attributes.is_enumerable()) {
                continue;
            }
            let value = web.get(object, *key);
            let value = value.unwrap_or_else(|_| web.take_exception());
            let value = self.value(value, depth, nodes);
            members.push(Json::Array(vec![key.display().into(), value]));
        }
        Json::Array(members)
    }

    /// Copies a node with what is in it down to a depth.
    fn node(&mut self, node: NodeRef, depth: usize) -> Json {
        let agent = self.agent;
        let web = agent.web();
        let mut shown = object! {
            "nodeType": crate::nodes::node_type(node),
            "childNodeCount": node.children().count(),
            "backendNodeId": agent.number_of(node),
        };
        if let Some(window) = web.global_for(node.owner()) {
            let place = web.place_number(window);
            let ticket = agent.frame(place, |frame| frame.ticket).unwrap_or(0);
            shown.set("loaderId", agent.loader_id(ticket));
            shown.set("frameId", agent.frame_id(place));
        }
        if let Some(own) = node
            .as_character()
            .filter(|_| node.kind() != NodeKind::Doctype)
        {
            shown.set("nodeValue", own.data().clone());
        }
        if let Some(own) = node.as_attr() {
            let own = own.attribute.borrow();
            shown.set("localName", own.local.as_str());
            shown.set("namespaceURI", own.namespace.url());
            shown.set("nodeValue", web::node::value_of(node).unwrap_or_default());
        }
        if let Some(element) = node.as_element() {
            shown.set("localName", element.local.as_str());
            shown.set("namespaceURI", element.namespace.url());
            let attributes = element.attributes();
            let attributes = attributes.iter().map(|one| {
                let name = one.qualified().as_str().to_owned();
                (name, Json::from(one.value.to_string()))
            });
            shown.set("attributes", Json::Object(attributes.collect()));
            let shadow = match node.shadow() {
                Some(root) => self.inner_node(root, depth.saturating_sub(1), depth > 0),
                None => Json::Null,
            };
            shown.set("shadowRoot", shadow);
        }
        let mut is_seen = true;
        if let Some(shadow) = node.as_shadow() {
            let is_open = shadow.options.get().open;
            shown.set("mode", if is_open { "open" } else { "closed" });
            is_seen = match self.shadows {
                Shadows::None => false,
                Shadows::Open => is_open,
                Shadows::All => true,
            };
        }
        let holds = matches!(
            node.kind(),
            NodeKind::Element | NodeKind::Document | NodeKind::Fragment | NodeKind::Shadow
        );
        if holds && depth > 0 && is_seen {
            let children = node.children();
            let children = children.map(|child| self.inner_node(child, depth - 1, true));
            shown.set("children", Json::Array(children.collect()));
        }
        shown
    }

    /// Copies a node that is part of another one.
    fn inner_node(&mut self, node: NodeRef, depth: usize, is_deep: bool) -> Json {
        let depth = if is_deep && node.as_shadow().is_some() {
            depth + 1
        } else {
            depth
        };
        let value = self.node(node, depth);
        object! { "type": "node", "value": value }
    }

    /// Takes the numbers of objects that are there once out of a copy, and
    /// words clients do not know.
    fn tidy(&self, shown: &mut Json) {
        match shown {
            Json::Array(items) => items.iter_mut().for_each(|item| self.tidy(item)),
            Json::Object(members) => {
                members.retain(|(name, value)| {
                    let number = value.as_i64().and_then(|number| u32::try_from(number).ok());
                    name != "weakLocalObjectReference"
                        || number.is_some_and(|number| self.repeated.contains(&number))
                });
                for (_, value) in members {
                    self.tidy(value);
                }
            }
            _ => {}
        }
    }
}

/// Copies a value that is no object.
fn simple(web: &Web, value: Value) -> Json {
    if value.is_undefined() {
        return object! { "type": "undefined" };
    }
    if value.is_null() {
        return object! { "type": "null" };
    }
    if let Some(value) = value.as_bool() {
        return object! { "type": "boolean", "value": value };
    }
    if let Some(number) = value.as_number() {
        return match remote::odd_number(number) {
            Some(text) => object! { "type": "number", "value": text },
            None => object! { "type": "number", "value": number },
        };
    }
    if let Some(text) = value.as_string() {
        return object! { "type": "string", "value": text.to_string() };
    }
    if value.is_bigint() {
        return object! { "type": "bigint", "value": web.show(value) };
    }
    object! { "type": "symbol" }
}

/// The parts of the name of a node: the frame, the document and the number.
fn split_node_name(name: &str) -> Option<(&str, &str, usize)> {
    let rest = name.strip_prefix("f.")?;
    let (frame, rest) = rest.split_once(".d.")?;
    let (document, number) = rest.split_once(".e.")?;
    Some((frame, document, number.parse().ok()?))
}

/// Returns the name of a node for clients, which other sessions of the same
/// browser understand too.
pub fn node_name(agent: &Agent, node: NodeRef) -> String {
    let web = agent.web();
    let window = web.global_for(node.owner());
    let place = window.map_or(0, |window| web.place_number(window));
    let ticket = agent.frame(place, |frame| frame.ticket).unwrap_or(0);
    let (frame, document) = (agent.frame_id(place), agent.loader_id(ticket));
    format!("f.{frame}.d.{document}.e.{}", agent.number_of(node))
}

/// Why a name leads to no node.
enum Lost {
    /// Nobody ever got it for this frame.
    Unknown,
    /// Its document is gone.
    Stale,
}

/// Returns the node with a name in the document at a place.
fn find_node(agent: &Agent, place: u32, name: &str) -> Result<NodeRef, Lost> {
    let (frame, document, number) = split_node_name(name).ok_or(Lost::Unknown)?;
    if frame != frame_name(agent.engine, place) {
        return Err(Lost::Unknown);
    }
    let ticket = agent.frame(place, |frame| frame.ticket).unwrap_or(0);
    if document != agent.loader_id(ticket) {
        return Err(Lost::Stale);
    }
    let nodes = agent.kept.nodes.borrow();
    let found = number.checked_sub(1).and_then(|at| nodes.get(at));
    found.ok_or(Lost::Unknown)?.ok_or(Lost::Stale)
}

/// Makes the values descriptions stand for.
pub struct Maker<'a> {
    /// The agent.
    pub agent: &'a Agent,
    /// The session.
    pub session: &'a Session,
    /// The place of the window they are for.
    pub place: u32,
}

impl Maker<'_> {
    /// Makes a value from a local value of WebDriver BiDi.
    ///
    /// # Errors
    ///
    /// Fails when it refers to something that is not there or makes no sense.
    pub fn local(&self, given: &Json) -> Result<Value, Failure> {
        let web = self.agent.web();
        if let Some(name) = given.get("sharedId").as_str() {
            return match find_node(self.agent, self.place, name) {
                Ok(node) => Ok(web.wrap(node)),
                Err(_) => fail(format!("no such node: {name} was not found")),
            };
        }
        if let Some(name) = given.get("handle").as_str() {
            return match self.agent.handles.find(name) {
                Some((value, _)) => Ok(value),
                None => fail("no such handle: it was not found"),
            };
        }
        let content = given.get("value");
        let bad = |what: &str| fail(format!("invalid argument: {what}"));
        Ok(match given.get("type").as_str().unwrap_or("") {
            "undefined" => Value::UNDEFINED,
            "null" => Value::NULL,
            "number" => match content.as_str() {
                Some(text) => remote::read_odd(text).unwrap_or(Value::UNDEFINED),
                None => remote::read(web, content),
            },
            "string" | "boolean" => remote::read(web, content),
            "bigint" => {
                let digits = content.as_str().unwrap_or("");
                let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
                if digits.is_empty() || !digits.bytes().all(is_plain) {
                    return bad("a bigint cannot be read");
                }
                let made = web.run_script(format!("BigInt('{digits}')").as_bytes(), "");
                made.or_else(|_| {
                    web.take_exception();
                    bad("a bigint cannot be read")
                })?
            }
            "date" => {
                let text = remote::read(web, content);
                self.build(Proto::Date, &[text])?
            }
            "regexp" => {
                let pattern = remote::read(web, content.get("pattern"));
                let flags = content.get("flags").as_str().unwrap_or("");
                self.build(Proto::RegExp, &[pattern, web.text(flags)])?
            }
            "array" => self.list(content)?.into(),
            "set" => {
                let list = self.list(content)?;
                self.build(Proto::Set, &[list.into()])?
            }
            "map" => {
                let list = web.new_array(&[]);
                for (key, value) in self.pairs(content)?.iter().copied() {
                    web.push(list, web.new_array(&[key, value]).into());
                }
                self.build(Proto::Map, &[list.into()])?
            }
            "object" => {
                let made = web.new_object();
                for (key, value) in self.pairs(content)?.iter().copied() {
                    let Ok(key) = web.to_key(key) else {
                        web.take_exception();
                        return bad("a key cannot be used");
                    };
                    web.put(made, key, value, Attributes::ALL);
                }
                made.into()
            }
            "channel" => self.channel(content),
            _ => return bad("a value cannot be read"),
        })
    }

    /// Makes an object of a class of the language.
    fn build(&self, class: Proto, list: &[Value]) -> Result<Value, Failure> {
        let web = self.agent.web();
        let class = web.class_of(class);
        web.construct(class, list, class).or_else(|_| {
            let error = web.take_exception();
            fail(format!("invalid argument: {}", web.show(error)))
        })
    }

    /// Makes a list from descriptions.
    fn list(&self, given: &Json) -> Result<Obj, Failure> {
        let web = self.agent.web();
        let list = web.new_array(&[]);
        for item in given.items() {
            web.push(list, self.local(item)?);
        }
        Ok(list)
    }

    /// Makes the keys and values of a map or object.
    fn pairs(&self, given: &Json) -> Result<gc::List<'_, (Value, Value)>, Failure> {
        let web = self.agent.web();
        let mut pairs = gc::List::new(&web.heap);
        for pair in given.items() {
            let [key, value] = pair.items() else {
                return fail("invalid argument: a pair cannot be read");
            };
            let key = match key {
                Json::String(text) => web.text(text),
                key => self.local(key)?,
            };
            pairs.push((key, self.local(value)?));
        }
        Ok(pairs)
    }

    /// Makes a function that sends what it is called with to the client.
    pub fn channel(&self, given: &Json) -> Value {
        let web = self.agent.web();
        let function = web.new_native(
            web.key(""),
            1,
            |vm: &Vm, args: &Args| {
                let web = Web::of(vm);
                let session = web.string(args.capture(0));
                let channel = web.string(args.capture(1));
                let global = web.realm_of(args.callee)?.global;
                let value = args.get(0);
                web.tell(|watcher| watcher.sent(web, global, &session, &channel, value));
                Ok(Value::UNDEFINED)
            },
            vec![web.text(&self.session.name), web.text(&given.to_string())],
        );
        function.into()
    }

    /// Makes a value from an argument of a script of classic WebDriver.
    ///
    /// # Errors
    ///
    /// Fails when it refers to something that is not there.
    pub fn plain(&self, given: &Json) -> Result<Value, Failure> {
        let web = self.agent.web();
        match given {
            Json::Array(items) => {
                let list = web.new_array(&[]);
                for item in items {
                    web.push(list, self.plain(item)?);
                }
                Ok(list.into())
            }
            Json::Object(members) => {
                let has = |name: &str| given.get(name).as_str();
                if let Some(name) = has(ELEMENT) {
                    let node = self.element(name)?;
                    return Ok(web.wrap(node));
                }
                if let Some(name) = has(SHADOW) {
                    let node = self.shadow(name)?;
                    return Ok(web.wrap(node));
                }
                if let Some(name) = has(FRAME) {
                    return self.window(name, "no such frame", false);
                }
                if let Some(name) = has(WINDOW) {
                    return self.window(name, "no such window", true);
                }
                let names = [ELEMENT, SHADOW, FRAME, WINDOW];
                if members
                    .iter()
                    .any(|(name, _)| names.contains(&name.as_str()))
                {
                    return fail("invalid argument: a reference must be a string");
                }
                let made = web.new_object();
                for (name, value) in members {
                    let value = self.plain(value)?;
                    web.put(made, web.key_from(name), value, Attributes::ALL);
                }
                Ok(made.into())
            }
            given => Ok(remote::read(web, given)),
        }
    }

    /// Returns the object that stands for the window or frame with a name.
    fn window(&self, name: &str, why: &str, is_top: bool) -> Result<Value, Failure> {
        let place = place_named(self.agent.engine, name);
        let place = place.filter(|place| (self.agent.top_of(*place) == *place) == is_top);
        let window = place.and_then(|place| self.agent.window_at(place));
        match window {
            Some(window) => Ok(self.agent.web().outer_of(window)),
            None => fail(format!("{why}: {name}")),
        }
    }

    /// Returns the element with a name.
    ///
    /// # Errors
    ///
    /// Fails when there is none or it left the document.
    pub fn element(&self, name: &str) -> Result<NodeRef, Failure> {
        match find_node(self.agent, self.place, name) {
            Ok(node) if node.as_element().is_none() => fail("no such element: it is another node"),
            Ok(node) if !web::node::is_connected(node) => {
                fail("stale element reference: the element is not in the document")
            }
            Ok(node) => Ok(node),
            Err(Lost::Stale) => {
                fail("stale element reference: the document of the element is not shown")
            }
            Err(Lost::Unknown) => fail("no such element: it is not known in this frame"),
        }
    }

    /// Returns the shadow root with a name.
    ///
    /// # Errors
    ///
    /// Fails when there is none or it left the document.
    pub fn shadow(&self, name: &str) -> Result<NodeRef, Failure> {
        match find_node(self.agent, self.place, name) {
            Ok(node) if node.as_shadow().is_none() => fail("no such shadow root: it is no root"),
            Ok(node) if !web::node::is_connected(node) => {
                fail("detached shadow root: it is not in the document")
            }
            Ok(node) => Ok(node),
            Err(Lost::Stale) => fail("detached shadow root: its document is not shown"),
            Err(Lost::Unknown) => fail("no such shadow root: it is not known in this frame"),
        }
    }
}

/// Returns the names of all members of an object a loop goes over, also those it
/// inherits.
///
/// # Errors
///
/// Fails when a program throws.
fn shown_keys(web: &web::Web, object: Obj) -> js::value::Result<Vec<js::symbol::Key>> {
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut at = Some(object);
    while let Some(object) = at {
        for &key in web.own_keys(object)?.iter() {
            if key.as_symbol().is_some() || !seen.insert(key) {
                continue;
            }
            let own = web.own_property(object, key)?;
            if own.is_some_and(|own| own.attributes.is_enumerable()) {
                names.push(key);
            }
        }
        at = web.proto_of(object)?;
    }
    Ok(names)
}

/// Copies a value the way classic WebDriver does. `above` are the objects it is
/// part of.
///
/// # Errors
///
/// Fails when it is part of itself, a node of it is gone or a program throws.
pub fn plain(agent: &Agent, value: Value, above: &mut Vec<Obj>) -> Result<Json, Failure> {
    let web = agent.web();
    let threw = || {
        let error = web.take_exception();
        fail(format!("javascript error: {}", web.show(error)))
    };
    let Some(object) = value.as_object() else {
        if value.is_nullish() {
            return Ok(Json::Null);
        }
        if let Some(value) = value.as_bool() {
            return Ok(value.into());
        }
        if let Some(number) = value.as_number() {
            return Ok(number.into());
        }
        return match value.as_string() {
            Some(text) => Ok(text.to_string().into()),
            None => fail("javascript error: the value cannot be written"),
        };
    };
    if let Some(node) = web.as_node(value) {
        let is_there = web::node::is_connected(node);
        if node.as_element().is_some() {
            return match is_there {
                true => Ok(Json::Object(vec![(
                    ELEMENT.into(),
                    node_name(agent, node).into(),
                )])),
                false => fail("stale element reference: the element is not in the document"),
            };
        }
        if node.as_shadow().is_some() {
            return match is_there {
                true => Ok(Json::Object(vec![(
                    SHADOW.into(),
                    node_name(agent, node).into(),
                )])),
                false => fail("detached shadow root: it is not in the document"),
            };
        }
    }
    if let Some(window) = window_of(web, object) {
        let place = web.place_number(window);
        let is_top = agent.top_of(place) == place;
        let name = if is_top { WINDOW } else { FRAME };
        return Ok(Json::Object(vec![(
            name.into(),
            agent.frame_id(place).into(),
        )]));
    }
    if above.contains(&object) || above.len() > MOST_DEPTH {
        return fail("javascript error: the value is part of itself");
    }
    above.push(object);
    let is_list = Vm::nature(object) == Nature::Array
        || object.kind() == Kind::Arguments
        || object.data::<js::vm::IsArguments>().is_some()
        || ["DOMTokenList", "FileList", "HTMLCollection", "NodeList"]
            .into_iter()
            .any(|name| web.is_instance(object, Web::interface(name)));
    let copied = if is_list {
        let Ok(count) = web.length_of(object) else {
            return threw();
        };
        let mut items = Vec::new();
        for index in 0..count as usize {
            let Ok(item) = web.get(object, web.index_key(index as f64)) else {
                return threw();
            };
            items.push(plain(agent, item, above)?);
        }
        Json::Array(items)
    } else {
        let Ok(method) = web.get(object, web.key("toJSON")) else {
            return threw();
        };
        if method
            .as_object()
            .is_some_and(|method| method.is_callable())
        {
            let Ok(made) = web.call(method, value, &[]) else {
                return threw();
            };
            plain(agent, made, above)?
        } else {
            let Ok(keys) = shown_keys(web, object) else {
                return threw();
            };
            let mut members = Vec::new();
            for key in keys {
                let Ok(member) = web.get(object, key) else {
                    return threw();
                };
                members.push((key.display(), plain(agent, member, above)?));
            }
            Json::Object(members)
        }
    };
    above.pop();
    Ok(copied)
}

impl Agent {
    /// Tells a client that a program called one of its channels.
    pub fn tell_sent(&self, global: Obj, session: &str, channel: &str, value: Value) {
        let found = {
            let contexts = self.kept.contexts.borrow();
            let context = contexts
                .iter()
                .find(|context| context.realm.global == global);
            context.map(|context| context.id)
        };
        let (Some(context), Some(session)) = (found, self.session(session)) else {
            return;
        };
        let Ok(channel) = Json::parse(channel) else {
            return;
        };
        let given = channel.get("serializationOptions");
        let mut options = object! { "additionalParameters": object! {
            "maxNodeDepth": given.get("maxDomDepth").clone(),
            "includeShadowTree": given.get("includeShadowTree").clone(),
        } };
        options.set("maxDepth", given.get("maxObjectDepth").clone());
        let Ok(mut data) = copy(self, value, &options) else {
            return;
        };
        if channel.get("ownership").as_str() == Some("root") && value.as_object().is_some() {
            let handle = self.handles.hold(Held {
                value,
                context,
                session: session.number,
                group: String::new(),
            });
            data.set("handle", handle);
        }
        let params = object! {
            "channel": channel.get("channel").clone(),
            "data": data,
            "executionContextId": context,
        };
        session.send("Runtime.channelCalled", params);
    }
}
